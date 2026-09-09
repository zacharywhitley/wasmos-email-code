//! Smoke tests for `wasmcm-cm-host-wamr` under the ADR-014 `HostEngine`
//! shape.
//!
//! 1. **Compile-time**: [`WamrEngine`] is a `HostEngine`. This test
//!    binds `&dyn HostEngine` to a `WamrEngine` so any signature drift
//!    on the trait breaks the crate at build time.
//! 2. **Default-build runtime**: compile / instantiate / call all
//!    report `Error::UnsupportedFeature` with a diagnostic naming the
//!    `--features wamr` gate.
//! 3. **`--features wamr` runtime tests** are `#[ignore]` — they need
//!    WAMR's C sources built (cmake + toolchain), which we don't wire
//!    into CI at this milestone.

use wasmcm_cm_host_wamr::{DispatcherPool, WamrEngine, POOL_SIZE};
use wasmcm_host_api::{Error, HostEngine};

/// Compile-time assertion: `WamrEngine: HostEngine`. If the trait
/// grows (or `WamrEngine` stops satisfying it), the whole crate fails
/// to link the test binary before any body runs.
#[test]
fn wamr_engine_is_a_host_engine() {
    fn assert_is_host_engine<T: HostEngine>() {}
    assert_is_host_engine::<WamrEngine>();

    // Also assert dyn-object-safety so the runtime's `dyn HostEngine`
    // callsites can hold a `WamrEngine`.
    let engine = WamrEngine::new();
    let _dyn: &dyn HostEngine = &engine;
}

#[test]
fn engine_capabilities_reports_interp_defaults() {
    let engine = WamrEngine::new();
    let caps = engine.engine_capabilities();
    // WAMR interp baseline — matches ADR-013's function-by-function
    // table. Bulk-memory + multi-value + reference-types on;
    // SIMD/GC/memory64/tail-call off.
    assert!(caps.multi_value);
    assert!(caps.reference_types);
    assert!(caps.bulk_memory);
    assert!(!caps.simd);
    assert!(!caps.gc);
    assert!(!caps.tail_call);
}

#[test]
fn default_build_compile_reports_unsupported() {
    let engine = WamrEngine::new();
    let wat = br#"
        (module
          (func (export "answer") (result i32)
            i32.const 42))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();

    let result = engine.compile(&bytes);
    #[cfg(not(feature = "wamr"))]
    match result {
        Err(Error::UnsupportedFeature(msg)) => {
            assert!(
                msg.contains("--features wamr"),
                "diagnostic should name the feature gate: {msg}"
            );
        }
        other => panic!("expected UnsupportedFeature under default build, got {other:?}"),
    }
    #[cfg(feature = "wamr")]
    assert!(
        result.is_ok(),
        "compile should succeed under --features wamr"
    );
}

/// Blocker-2 wiring landed: `create_host_func` reserves a pool slot,
/// stashes the closure, and returns a live `FuncHandle`. Invoking that
/// handle via `HostEngine::call` routes back through the callback
/// table without any WAMR involvement.
#[test]
fn create_host_func_synthesizes_callable_handle() {
    use core::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use wasmcm_host_api::{FuncType, Value};

    let engine = WamrEngine::new();
    let counter = Arc::new(AtomicUsize::new(0));
    let counter_cb = counter.clone();
    let cb: wasmcm_host_api::HostFuncCallback = Arc::new(move |args| {
        counter_cb.fetch_add(1, Ordering::SeqCst);
        // Return the sum of two i32s as an i32.
        match args {
            [Value::I32(a), Value::I32(b)] => Ok(vec![Value::I32(a.wrapping_add(*b))]),
            _ => Err(wasmcm_host_api::Error::Invalid("wrong shape".into())),
        }
    });
    let ty = FuncType {
        params: vec![wasmcm_host_api::ValType::I32, wasmcm_host_api::ValType::I32],
        results: vec![wasmcm_host_api::ValType::I32],
    };
    let handle = engine
        .create_host_func(ty, cb)
        .expect("create_host_func must succeed once Blocker-2 wiring lands");
    let out = engine
        .call(handle, &[Value::I32(20), Value::I32(22)])
        .expect("call routes through the stored callback");
    assert_eq!(out.len(), 1);
    match out[0] {
        Value::I32(v) => assert_eq!(v, 42),
        other => panic!("unexpected result: {other:?}"),
    }
    assert_eq!(counter.load(Ordering::SeqCst), 1);
    // Release reclaims the pool slot so it's available for a future
    // reservation.
    assert!(engine.release_func(handle).is_ok());
}

/// The Ext variant threads the engine borrow through to the callback.
/// The test callback samples the engine capabilities (a table-free
/// method) and returns them as an i32 so the round-trip is observable.
#[test]
fn create_host_func_ext_receives_engine_borrow() {
    use std::sync::Arc;
    use wasmcm_host_api::{FuncType, HostEngine, Value};

    let engine = WamrEngine::new();
    let cb: wasmcm_host_api::HostFuncCallbackExt =
        Arc::new(|eng: &dyn HostEngine, _args: &[Value]| {
            // The engine borrow must be usable — hit an infallible
            // introspection method that touches no tables.
            let caps = eng.engine_capabilities();
            Ok(vec![Value::I32(i32::from(caps.multi_value))])
        });
    let ty = FuncType {
        params: Vec::new(),
        results: vec![wasmcm_host_api::ValType::I32],
    };
    let handle = engine
        .create_host_func_ext(ty, cb)
        .expect("create_host_func_ext must succeed");
    let out = engine
        .call(handle, &[])
        .expect("call routes through Ext arm");
    assert_eq!(out.len(), 1);
    match out[0] {
        Value::I32(v) => assert_eq!(v, 1, "multi_value is on in the WAMR interp defaults"),
        other => panic!("unexpected result: {other:?}"),
    }
}

/// The Async variant uses the identical per-call surface as Ext, so
/// dispatching through the callback table is a straight passthrough.
#[test]
fn create_host_func_async_dispatches_synchronously() {
    use std::sync::Arc;
    use wasmcm_host_api::{FuncType, HostEngine, Value};

    let engine = WamrEngine::new();
    let cb: wasmcm_host_api::HostFuncCallbackAsync =
        Arc::new(|_eng: &dyn HostEngine, _args: &[Value]| Ok(vec![Value::I64(7)]));
    let ty = FuncType {
        params: Vec::new(),
        results: vec![wasmcm_host_api::ValType::I64],
    };
    let handle = engine
        .create_host_func_async(ty, cb)
        .expect("create_host_func_async must succeed");
    let out = engine
        .call(handle, &[])
        .expect("call routes through Async arm");
    match out.as_slice() {
        [Value::I64(7)] => (),
        other => panic!("unexpected result: {other:?}"),
    }
}

/// Chain 256 successful `create_host_func` registrations, then verify
/// the 257th surfaces the pool-ceiling diagnostic. Matches the ADR-013
/// Blocker-2 exhaustion contract.
#[test]
fn create_host_func_pool_exhaustion_surfaces_ceiling() {
    use std::sync::Arc;
    use wasmcm_cm_host_wamr::POOL_SIZE;
    use wasmcm_host_api::{FuncType, HostFuncCallback};

    let engine = WamrEngine::new();
    let ty = FuncType {
        params: Vec::new(),
        results: Vec::new(),
    };
    let cb_factory = || -> HostFuncCallback { Arc::new(|_| Ok(Vec::new())) };
    // Reserve every slot in the pool.
    for i in 0..POOL_SIZE {
        engine
            .create_host_func(ty.clone(), cb_factory())
            .unwrap_or_else(|e| panic!("slot {i}/{POOL_SIZE} should have succeeded: {e:?}"));
    }
    // 257th must surface the exhaustion diagnostic.
    let err = engine
        .create_host_func(ty.clone(), cb_factory())
        .expect_err("pool must be exhausted");
    match err {
        Error::UnsupportedFeature(msg) => {
            assert!(
                msg.contains(&format!("{POOL_SIZE}")),
                "diagnostic should name the ceiling ({POOL_SIZE}): {msg}"
            );
            assert!(
                msg.contains("dispatcher.rs"),
                "diagnostic should point at hosts/wamr-cm/src/dispatcher.rs: {msg}"
            );
        }
        other => panic!("expected UnsupportedFeature naming the ceiling, got {other:?}"),
    }
}

/// After the pool is exhausted, releasing a live handle frees its slot
/// so a fresh registration can succeed.
#[test]
fn release_func_reclaims_callback_pool_slot() {
    use std::sync::Arc;
    use wasmcm_cm_host_wamr::POOL_SIZE;
    use wasmcm_host_api::{FuncType, HostFuncCallback};

    let engine = WamrEngine::new();
    let ty = FuncType {
        params: Vec::new(),
        results: Vec::new(),
    };
    let cb_factory = || -> HostFuncCallback { Arc::new(|_| Ok(Vec::new())) };
    let mut handles = Vec::with_capacity(POOL_SIZE);
    for _ in 0..POOL_SIZE {
        handles.push(engine.create_host_func(ty.clone(), cb_factory()).unwrap());
    }
    assert!(engine.create_host_func(ty.clone(), cb_factory()).is_err());
    // Release one slot and try again.
    engine.release_func(handles.remove(0)).unwrap();
    assert!(engine.create_host_func(ty, cb_factory()).is_ok());
}

#[test]
fn dispatcher_pool_capacity_matches_adr() {
    let pool = DispatcherPool::new();
    for i in 0..POOL_SIZE {
        assert!(pool.reserve(i as u64).is_ok());
    }
    // Overflow surfaces the pool ceiling per ADR-013 Blocker 2.
    assert!(pool.reserve(9999).is_err());
}

#[test]
fn engine_carries_dispatcher_pool_at_full_capacity() {
    let engine = WamrEngine::new();
    // The engine constructs its own pool at ADR-013 Blocker-2 capacity.
    let pool = engine.dispatcher_pool();
    for i in 0..POOL_SIZE {
        assert!(pool.reserve(i as u64).is_ok());
    }
    assert!(pool.reserve(9999).is_err());
}

/// End-to-end smoke: real WAMR C-source runtime executes a trivial
/// wat module through the ADR-014 `HostEngine` surface.
///
/// Requires `--features wamr` (pulls WAMR C sources; cmake toolchain
/// needed) and the workspace `.cargo/config.toml` env
/// `CMAKE_POLICY_VERSION_MINIMUM=3.5` (CMake 4.x compat, per the
/// pinned WAMR's `cmake_minimum_required(VERSION 3.0)`).
///
/// Under the default build (`cargo test -p wasmcm-cm-host-wamr`
/// without any features) this test does not compile in the first
/// place — the `#[cfg(feature = "wamr")]` gate strips it from the
/// test binary — so a fresh checkout without cmake still runs the
/// rest of the crate's default-build assertions cleanly.
#[test]
#[cfg(feature = "wamr")]
fn wamr_compile_instantiate_call_answer() {
    let engine = WamrEngine::new();
    let wat = br#"
        (module
          (func (export "answer") (result i32)
            i32.const 42))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();

    let module = engine.compile(&bytes).expect("compile");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let func = engine
        .instance_export_func(instance, "answer")
        .expect("instance_export_func")
        .expect("export present");
    let results = engine.call(func, &[]).expect("call");
    assert_eq!(results.len(), 1);
    match results[0] {
        wasmcm_host_api::Value::I32(v) => assert_eq!(v, 42),
        other => panic!("unexpected return: {other:?}"),
    }
}

/// Blocker-2 end-to-end smoke: guest wasm imports a host-provided
/// `env.add(i32, i32) -> i32`, calls it with `(5, 7)`, returns the
/// result to the host through the ADR-014 `HostEngine::call` path.
///
/// Exercises the full guest → host callback dispatch chain:
/// 1. `create_host_func` reserves a `CallbackTable` slot + stores
///    the closure.
/// 2. `instantiate` registers the closure as a WAMR native symbol
///    under `env.add` with the shared `wamr_dispatch_trampoline`
///    and `attachment=slot`.
/// 3. `wasm_runtime_call_wasm` publishes the engine pointer to
///    `ENGINE_TLS`.
/// 4. Guest wasm's `call $add` reaches the native import →
///    trampoline reads slot from attachment + engine from TLS →
///    dispatches the closure with decoded args → writes return
///    value back to `args[0]`.
///
/// Requires `--features wamr`.
#[test]
#[cfg(feature = "wamr")]
fn wamr_guest_calls_host_add_via_native_symbol() {
    use std::sync::Arc;
    use wasmcm_host_api::engine::HostFuncCallback;
    use wasmcm_host_api::{ExternBinding, ExternImport, FuncType, ImportKey, ValType, Value};

    let engine = WamrEngine::new();

    // Guest module: imports env.add(i32,i32)->i32, exports
    // driver()->i32 that calls add(5,7) and returns the result.
    let wat = br#"
        (module
          (import "env" "add" (func $add (param i32 i32) (result i32)))
          (func (export "driver") (result i32)
            i32.const 5
            i32.const 7
            call $add))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();

    // Register the host closure BEFORE instantiate — the instantiate
    // path registers the natives with WAMR.
    let ty = FuncType {
        params: vec![ValType::I32, ValType::I32],
        results: vec![ValType::I32],
    };
    let cb: HostFuncCallback = Arc::new(|args: &[Value]| -> Result<Vec<Value>, Error> {
        assert_eq!(args.len(), 2, "add: expected 2 args, got {}", args.len());
        let a = match args[0] {
            Value::I32(x) => x,
            _ => panic!("arg 0 not i32"),
        };
        let b = match args[1] {
            Value::I32(x) => x,
            _ => panic!("arg 1 not i32"),
        };
        Ok(vec![Value::I32(a + b)])
    });
    let cb_handle = engine.create_host_func(ty, cb).expect("create_host_func");

    let module = engine.compile(&bytes).expect("compile");
    let imports = [ExternImport {
        key: ImportKey {
            module: "env".to_string(),
            name: "add".to_string(),
        },
        binding: ExternBinding::CoreFunc(cb_handle),
    }];
    let instance = engine.instantiate(module, &imports).expect("instantiate");
    let driver = engine
        .instance_export_func(instance, "driver")
        .expect("instance_export_func")
        .expect("export present");
    let results = engine.call(driver, &[]).expect("call driver");
    assert_eq!(results.len(), 1);
    match results[0] {
        Value::I32(v) => assert_eq!(v, 12, "5 + 7 = 12"),
        other => panic!("unexpected return: {other:?}"),
    }
}

/// Post-a974887 unlock: `func_type_of` returns the actual FuncType
/// via `ffi::reflection::function_type` — the raw
/// `wasm_function_inst_t` stored on `WamrFunctionRef::Sdk` bypasses
/// the SDK's private-field accessor gap.
#[test]
#[cfg(feature = "wamr")]
fn wamr_func_type_of_returns_real_signature() {
    use wasmcm_host_api::ValType;

    let engine = WamrEngine::new();
    // `mul(i32, i64) -> f64` — mixed-kind params + a distinct-kind
    // result so a mis-decoded valkind byte would show up.
    let wat = br#"
        (module
          (func (export "mul") (param i32) (param i64) (result f64)
            local.get 0
            f64.convert_i32_s
            local.get 1
            f64.convert_i64_s
            f64.mul))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();
    let module = engine.compile(&bytes).expect("compile");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let func = engine
        .instance_export_func(instance, "mul")
        .expect("instance_export_func")
        .expect("export present");
    let ty = engine.func_type_of(func);
    assert_eq!(ty.params, vec![ValType::I32, ValType::I64]);
    assert_eq!(ty.results, vec![ValType::F64]);
}

/// Externref params + results across the guest → host callback
/// trampoline: `wamr_sig_letter` maps `ValType::ExternRef` to WAMR's
/// `'r'` letter, which its raw-natives ABI converts to an opaque
/// uintptr_t object pointer on the way into the trampoline and back
/// to a u32 externref index on the way out.  Round-trip check:
/// guest passes `ref.null extern` to a host echo callback that
/// returns it verbatim; the host sees `Value::ExternRef(None)` and
/// returns the same.  Guest can then hand the round-tripped null
/// back to its driver as an i32 count-of-nulls (1).
#[test]
#[cfg(feature = "wamr")]
fn wamr_trampoline_externref_round_trip() {
    use std::sync::Arc;
    use wasmcm_host_api::engine::HostFuncCallback;
    use wasmcm_host_api::{ExternBinding, ExternImport, FuncType, ImportKey, ValType, Value};

    let engine = WamrEngine::new();
    // Guest imports env.echo(externref) -> externref; exports
    // driver() -> i32 that calls echo(ref.null extern) and returns
    // ref.is_null on the result (1 if null, 0 otherwise).
    let wat = br#"
        (module
          (import "env" "echo" (func $echo (param externref) (result externref)))
          (func (export "driver") (result i32)
            ref.null extern
            call $echo
            ref.is_null))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();

    let ty = FuncType {
        params: vec![ValType::ExternRef],
        results: vec![ValType::ExternRef],
    };
    let cb: HostFuncCallback = Arc::new(|args: &[Value]| -> Result<Vec<Value>, Error> {
        // Host echo: whatever slot WAMR handed us for the guest's
        // `ref.null extern`, hand the same u64 back.  Semantically the
        // guest expects to observe its ref.null on the return side.
        // (See `wamr_dispatch_trampoline`'s asymmetric null encoding
        // comment for why raw=0 in ↔ raw=u64::MAX out.)
        match &args[0] {
            Value::ExternRef(slot) => Ok(vec![Value::ExternRef(*slot)]),
            other => panic!("host echo got non-externref: {other:?}"),
        }
    });
    let cb_handle = engine.create_host_func(ty, cb).unwrap();

    let module = engine.compile(&bytes).expect("compile");
    let imports = [ExternImport {
        key: ImportKey {
            module: "env".to_string(),
            name: "echo".to_string(),
        },
        binding: ExternBinding::CoreFunc(cb_handle),
    }];
    let instance = engine.instantiate(module, &imports).expect("instantiate");
    let driver = engine
        .instance_export_func(instance, "driver")
        .expect("instance_export_func")
        .expect("driver export present");
    let results = engine.call(driver, &[]).expect("call driver");
    match results.as_slice() {
        [Value::I32(1)] => (),
        other => panic!("expected 1 (null externref round-tripped), got {other:?}"),
    }
}

/// Native-symbol unregistration on `WamrEngine::drop`.
///
/// Two engines register the SAME `(module_name, symbol_name)` pair
/// (`env.add`) with different callback closures.  Historically WAMR's
/// registry accepts only one registration per (module_name, symbol_name)
/// tuple; the second `wasm_runtime_register_natives_raw` call for a
/// name that's already present is a no-op.  If Drop's
/// `wasm_runtime_unregister_natives` fires correctly on the first
/// engine, the second engine's callback takes precedence and the
/// guest sees its return value.  If Drop is broken the second engine
/// still binds to the first engine's callback pool — but by then the
/// first engine has been dropped and its callback storage freed, so
/// invoking through the second engine would fault.
///
/// Success is: the second engine's `env.add(5, 7)` returns 12 via the
/// SECOND engine's callback (which returns `a + b`), not the first
/// engine's (which would return `a * b`).
#[test]
#[cfg(feature = "wamr")]
fn wamr_drop_unregisters_native_symbols() {
    use std::sync::Arc;
    use wasmcm_host_api::engine::HostFuncCallback;
    use wasmcm_host_api::{ExternBinding, ExternImport, FuncType, ImportKey, ValType, Value};

    let wat = br#"
        (module
          (import "env" "add" (func $add (param i32 i32) (result i32)))
          (func (export "driver") (result i32)
            i32.const 5
            i32.const 7
            call $add))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();

    let ty = || FuncType {
        params: vec![ValType::I32, ValType::I32],
        results: vec![ValType::I32],
    };

    // Engine #1: multiply (would return 35).  Drop unregisters natives.
    {
        let e1 = WamrEngine::new();
        let cb_mul: HostFuncCallback = Arc::new(|args: &[Value]| -> Result<Vec<Value>, Error> {
            let (Value::I32(a), Value::I32(b)) = (args[0].clone(), args[1].clone()) else {
                unreachable!();
            };
            Ok(vec![Value::I32(a * b)])
        });
        let h1 = e1.create_host_func(ty(), cb_mul).unwrap();
        let m1 = e1.compile(&bytes).unwrap();
        let imports = [ExternImport {
            key: ImportKey {
                module: "env".to_string(),
                name: "add".to_string(),
            },
            binding: ExternBinding::CoreFunc(h1),
        }];
        let _ = e1.instantiate(m1, &imports).unwrap();
        // e1 drops here — Drop calls wasm_runtime_unregister_natives.
    }

    // Engine #2: sum (returns 12).  If unregister worked, this
    // registration binds fresh; the guest sees the sum callback.
    let e2 = WamrEngine::new();
    let cb_sum: HostFuncCallback = Arc::new(|args: &[Value]| -> Result<Vec<Value>, Error> {
        let (Value::I32(a), Value::I32(b)) = (args[0].clone(), args[1].clone()) else {
            unreachable!();
        };
        Ok(vec![Value::I32(a + b)])
    });
    let h2 = e2.create_host_func(ty(), cb_sum).unwrap();
    let m2 = e2.compile(&bytes).unwrap();
    let imports = [ExternImport {
        key: ImportKey {
            module: "env".to_string(),
            name: "add".to_string(),
        },
        binding: ExternBinding::CoreFunc(h2),
    }];
    let inst = e2.instantiate(m2, &imports).unwrap();
    let driver = e2
        .instance_export_func(inst, "driver")
        .unwrap()
        .expect("driver export present");
    let results = e2.call(driver, &[]).expect("driver call succeeds");
    match results.as_slice() {
        [Value::I32(12)] => (),
        other => panic!(
            "expected engine-#2 sum callback (12); got {other:?} — \
             suggests engine-#1 registration was not unregistered on drop"
        ),
    }
}

/// MEMORY_SIZE_PAGES unlock: query the current linear-memory size via
/// the `wasm_runtime_addr_app_to_native` + `wasm_runtime_get_native_addr_range`
/// pair.  Also verifies the pre-grow snapshot in `memory_grow` returns
/// the real previous page count (the trait-doc contract "returns size
/// BEFORE growth"), using the no-op `delta=0` path which WAMR's
/// `wasm_enlarge_memory_internal` short-circuits to `return true`
/// before touching the underlying mremap — that lets us prove the
/// snapshot path without depending on host-initiated realloc behaviour.
///
/// Guest-side `memory.grow` is a separate concern already covered by
/// spec conformance tests upstream; this smoke exists to lock the
/// query wire, not to re-test WAMR's grow implementation.
#[test]
#[cfg(feature = "wamr")]
fn wamr_memory_size_pages_reports_real_count() {
    let engine = WamrEngine::new();
    let wat = br#"
        (module
          (memory (export "m") 1 10))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();
    let module = engine.compile(&bytes).expect("compile");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let mem = engine
        .instance_export_memory(instance, "m")
        .expect("instance_export_memory")
        .expect("memory export present");

    // Declared `(memory 1 10)` — but `Instance::new_with_args(rt, module,
    // stack=64K, heap=64K)` inserts one extra page for WAMR's "app heap"
    // when heap_size > 0 (interpreter/wasm_runtime.c: `init_page_count
    // += inc_page_count`).  `memory->cur_page_count` — and every
    // WAMR-visible query — reflects that fold-in.  We match WAMR's own
    // view: 1 declared + 1 heap = 2.  Get this wrong and every guest's
    // `memory.size` opcode would also mismatch the HostEngine surface.
    let initial = engine.memory_size_pages(mem);
    assert_eq!(initial, 2, "declared 1 + WAMR app heap 1");

    // `memory_grow(delta=0)` reaches `wasm_enlarge_memory_internal`'s
    // early-return path (`if (inc_page_count <= 0) return true;`) without
    // triggering realloc, but our host wrapper still snapshots the
    // pre-grow page count first.  Confirms both the trait's "returns
    // pre-grow size" contract and that the snapshot path uses the same
    // FFI query as `memory_size_pages`.
    let prev = engine.memory_grow(mem, 0).expect("memory_grow(0)");
    assert_eq!(prev, initial, "grow snapshot matches current query");
}

/// ADR-016 non-null init round-trip: a FuncHandle sourced from
/// `HostEngine::table_get` on a given table can be passed back as
/// `Value::FuncRef(Some(_))` to `table_grow` / `table_set` on the
/// SAME table.  Uses the `_grow_at_` / `_set_at_` proxies (added
/// in the injector post-a77088c) that source the funcref via
/// `table.get $t src_slot`.  Cross-table + create_host_func-minted
/// FuncHandles still refuse — see the sibling smoke.
#[test]
#[cfg(feature = "wamr")]
fn wamr_table_grow_and_set_with_same_table_funcref_init() {
    use wasmcm_host_api::Value;

    let engine = WamrEngine::new();
    // Two elem slots so table_get(slot 0) gives us a valid funcref
    // to reproject via ADR-016's _grow_at_ / _set_at_.
    let wat = br#"
        (module
          (func $forty_two (result i32) i32.const 42)
          (func $ninety_nine (result i32) i32.const 99)
          (table (export "t") 2 4 funcref)
          (elem (i32.const 0) $forty_two)
          (elem (i32.const 1) $ninety_nine))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();
    let module = engine
        .compile_with_proxies(&bytes)
        .expect("compile_with_proxies");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let tbl = engine
        .instance_export_table(instance, "t")
        .expect("instance_export_table")
        .expect("table export present");

    // Sourced-from-same-table FuncHandle (slot 0 → $forty_two).
    let Value::FuncRef(Some(fh_forty_two)) = engine.table_get(tbl, 0).expect("table_get slot 0")
    else {
        panic!("expected non-null FuncRef at slot 0");
    };

    // Grow by 1 initializing new slot with $forty_two.  Proxy
    // routing detects the same-table origin + routes through the
    // ADR-016 `_grow_at_` proxy with src_slot = 0.
    let prev = engine
        .table_grow(tbl, 1, Value::FuncRef(Some(fh_forty_two)))
        .expect("table_grow with same-table FuncRef(Some) init");
    assert_eq!(prev, 2, "pre-grow size = 2 (elem slots 0..2)");
    assert_eq!(engine.table_size(tbl), 3);

    // Verify: slot 2 now points at $forty_two.  Cross-check via
    // table_get + call.
    let Value::FuncRef(Some(fh_grown)) = engine.table_get(tbl, 2).expect("table_get slot 2") else {
        panic!("expected non-null FuncRef at freshly-grown slot 2");
    };
    match engine.call(fh_grown, &[]).expect("call grown slot's func") {
        v if matches!(v.as_slice(), [Value::I32(42)]) => (),
        other => panic!("expected 42 from same-table-init grown slot, got {other:?}"),
    }

    // Also try table_set with a same-table FuncHandle: overwrite
    // slot 2 with $ninety_nine (source slot 1).
    let Value::FuncRef(Some(fh_ninety_nine)) = engine.table_get(tbl, 1).expect("table_get slot 1")
    else {
        panic!("expected non-null FuncRef at slot 1");
    };
    engine
        .table_set(tbl, 2, Value::FuncRef(Some(fh_ninety_nine)))
        .expect("table_set with same-table FuncRef(Some)");
    let Value::FuncRef(Some(fh_slot2)) = engine
        .table_get(tbl, 2)
        .expect("table_get slot 2 after set")
    else {
        panic!("expected non-null FuncRef at overwritten slot 2");
    };
    match engine.call(fh_slot2, &[]).expect("call overwritten slot") {
        v if matches!(v.as_slice(), [Value::I32(99)]) => (),
        other => panic!("expected 99 after ADR-016 set_at reprojection, got {other:?}"),
    }
}

/// A FuncHandle from `create_host_func` has no table-slot origin,
/// so `table_grow` / `table_set` with `Value::FuncRef(Some(fh))`
/// still refuses per ADR-016 §6 — no way to inject a
/// host-synthesized closure into a guest-visible funcref namespace
/// through the raw-natives ABI on WAMR.
#[test]
#[cfg(feature = "wamr")]
fn wamr_table_grow_with_host_synthesized_funcref_refused() {
    use wasmcm_host_api::{FuncType, HostFuncCallback, Value};

    let engine = WamrEngine::new();
    let wat = br#"
        (module
          (func $noop)
          (table (export "t") 1 funcref)
          (elem (i32.const 0) $noop))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();
    let module = engine
        .compile_with_proxies(&bytes)
        .expect("compile_with_proxies");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let tbl = engine
        .instance_export_table(instance, "t")
        .expect("instance_export_table")
        .expect("table export present");

    // create_host_func-minted FuncHandle — no origin.
    let ty = FuncType {
        params: Vec::new(),
        results: Vec::new(),
    };
    let cb: HostFuncCallback = std::sync::Arc::new(|_| Ok(Vec::new()));
    let fh = engine.create_host_func(ty, cb).expect("create_host_func");

    match engine.table_grow(tbl, 1, Value::FuncRef(Some(fh))) {
        Err(Error::UnsupportedFeature(msg)) => {
            let msg_lower = msg.to_lowercase();
            assert!(
                msg_lower.contains("adr-016") && msg_lower.contains("same table"),
                "diagnostic should reference ADR-016 same-table restriction: {msg}"
            );
        }
        other => panic!(
            "expected UnsupportedFeature naming ADR-016 same-table restriction, got {other:?}"
        ),
    }
    match engine.table_set(tbl, 0, Value::FuncRef(Some(fh))) {
        Err(Error::UnsupportedFeature(msg)) => {
            assert!(
                msg.to_lowercase().contains("adr-016"),
                "diagnostic should reference ADR-016: {msg}"
            );
        }
        other => panic!("expected UnsupportedFeature, got {other:?}"),
    }
}

/// `HostEngine::instantiate` accepts `ExternBinding::Func` (the
/// dispatcher-callback pattern) on the WAMR backend now that
/// `WamrEngine` maintains a `dispatcher_callback_map` and the
/// trampoline routes DispatcherId slots through it.  Consumers
/// pre-register their closures via
/// `register_dispatcher_callback(callback_id, cb)`, then pass
/// `ExternBinding::Func(FuncBinding { ty, callback_id })` to
/// instantiate.
#[test]
#[cfg(feature = "wamr")]
fn wamr_extern_binding_func_dispatcher_round_trip() {
    use std::sync::Arc;
    use wasmcm_host_api::engine::HostFuncCallback;
    use wasmcm_host_api::extern_import::FuncBinding;
    use wasmcm_host_api::{ExternBinding, ExternImport, FuncType, ImportKey, ValType, Value};

    let engine = WamrEngine::new();
    let wat = br#"
        (module
          (import "env" "sum3" (func $sum3 (param i32 i32 i32) (result i32)))
          (func (export "driver") (result i32)
            i32.const 4
            i32.const 5
            i32.const 6
            call $sum3))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();

    // Register the dispatcher callback for id 0xC0FFEE.
    let cb: HostFuncCallback = Arc::new(|args: &[Value]| -> Result<Vec<Value>, Error> {
        let (a, b, c) = match (&args[0], &args[1], &args[2]) {
            (Value::I32(a), Value::I32(b), Value::I32(c)) => (*a, *b, *c),
            _ => panic!("sum3 got non-i32 args"),
        };
        Ok(vec![Value::I32(a + b + c)])
    });
    engine
        .register_dispatcher_callback(0xC0FFEE, cb)
        .expect("register_dispatcher_callback");

    let module = engine.compile(&bytes).expect("compile");
    let ty = FuncType {
        params: vec![ValType::I32, ValType::I32, ValType::I32],
        results: vec![ValType::I32],
    };
    let imports = [ExternImport {
        key: ImportKey {
            module: "env".to_string(),
            name: "sum3".to_string(),
        },
        binding: ExternBinding::Func(FuncBinding {
            ty,
            callback_id: 0xC0FFEE,
        }),
    }];
    let instance = engine.instantiate(module, &imports).expect("instantiate");
    let driver = engine
        .instance_export_func(instance, "driver")
        .expect("instance_export_func")
        .expect("driver export present");
    let out = engine.call(driver, &[]).expect("call driver");
    match out.as_slice() {
        [Value::I32(15)] => (),
        other => panic!("expected 15 (4 + 5 + 6), got {other:?}"),
    }
}

/// An unregistered `callback_id` at guest-call time surfaces a
/// clean `UnsupportedFeature` naming the missing registration
/// (via a WAMR trap containing that message).  Instantiate still
/// succeeds — the trampoline can't verify registration until the
/// import actually fires, so registration is a lazy check.
#[test]
#[cfg(feature = "wamr")]
fn wamr_extern_binding_func_missing_registration_traps() {
    use wasmcm_host_api::extern_import::FuncBinding;
    use wasmcm_host_api::{ExternBinding, ExternImport, FuncType, ImportKey, ValType};

    let engine = WamrEngine::new();
    let wat = br#"
        (module
          (import "env" "ghost" (func $ghost (result i32)))
          (func (export "driver") (result i32)
            call $ghost))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();
    let module = engine.compile(&bytes).expect("compile");
    let imports = [ExternImport {
        key: ImportKey {
            module: "env".to_string(),
            name: "ghost".to_string(),
        },
        binding: ExternBinding::Func(FuncBinding {
            ty: FuncType {
                params: Vec::new(),
                results: vec![ValType::I32],
            },
            callback_id: 0xDEAD,
        }),
    }];
    let instance = engine.instantiate(module, &imports).expect("instantiate");
    let driver = engine
        .instance_export_func(instance, "driver")
        .expect("instance_export_func")
        .expect("driver export present");
    // Guest call fires the import → trampoline looks up callback_id
    // 0xDEAD in the (empty) registry → sets a WAMR exception with the
    // diagnostic → HostEngine::call surfaces the exception as an
    // Error::Trap containing the message.
    match engine.call(driver, &[]) {
        Err(Error::Trap(trap)) => {
            // WAMR's exception buffer truncates at ~128 chars — the
            // full "no host closure ... call register_dispatcher_callback"
            // wording is cut off in the reported message.  Assert on
            // what survives the truncation: the "ExternBinding::Func"
            // + "callback_id" tokens that appear early.  Enough to
            // route a puzzled consumer to the right doc.
            let s = format!("{trap:?}");
            assert!(
                s.contains("ExternBinding::Func") && s.contains("callback_i"),
                "trap message should name the ExternBinding::Func + callback_id \
                 refusal path (WAMR truncates the buffer): {s}"
            );
        }
        other => panic!("expected Trap for missing dispatcher registration, got {other:?}"),
    }
}

/// `HostEngine::instance_export_memory` behaviour on the WAMR backend:
/// ignores the `name` arg and returns a handle to the module's
/// default memory unconditionally.  See
/// `ffi::upstream_status::MULTI_MEMORY` — WAMR interpreter mode
/// doesn't implement multi-memory and wamr-sys exposes no
/// name-lookup accessor, so the arg has no meaningful use.  This
/// smoke locks the "any name resolves + memory ops work" contract:
/// callers can pass "" or the export's declared name interchangeably.
#[test]
#[cfg(feature = "wamr")]
fn wamr_instance_export_memory_ignores_name_returns_default() {
    let engine = WamrEngine::new();
    let wat = br#"
        (module
          (memory (export "m") 1))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();
    let module = engine.compile(&bytes).expect("compile");
    let instance = engine.instantiate(module, &[]).expect("instantiate");

    // Every lookup succeeds: the declared name, empty string, and an
    // entirely made-up name all resolve to the default memory.
    let by_declared = engine
        .instance_export_memory(instance, "m")
        .expect("instance_export_memory declared name")
        .expect("memory present");
    let by_empty = engine
        .instance_export_memory(instance, "")
        .expect("instance_export_memory empty name")
        .expect("memory present");
    let by_fake = engine
        .instance_export_memory(instance, "nonexistent")
        .expect("instance_export_memory fake name")
        .expect("memory present");

    // All three handles read + write the same underlying default
    // memory — write via one, observe via another.
    engine
        .memory_write(by_declared, 0, &[0xAB, 0xCD, 0xEF, 0x12])
        .expect("write via declared-name handle");
    assert_eq!(
        engine
            .memory_read(by_empty, 0, 4)
            .expect("read via empty-name handle"),
        vec![0xAB, 0xCD, 0xEF, 0x12],
        "empty-name handle should see the same memory"
    );
    assert_eq!(
        engine
            .memory_read(by_fake, 0, 4)
            .expect("read via fake-name handle"),
        vec![0xAB, 0xCD, 0xEF, 0x12],
        "fake-name handle should see the same memory"
    );
}

/// ADR-016 externref-null: `table_grow` / `table_set` with a null
/// `Value::ExternRef(None)` on an externref-typed table succeeds
/// via the `_grow_externref_` / `_set_externref_` proxies.
/// Non-null `Value::ExternRef(Some(_))` still refuses — see
/// `wamr_table_set_externref_some_refused`.
#[test]
#[cfg(feature = "wamr")]
fn wamr_table_grow_and_set_null_externref_via_proxies() {
    use wasmcm_host_api::Value;

    let engine = WamrEngine::new();
    let wat = br#"
        (module
          (table (export "t") 1 4 externref))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();
    let module = engine
        .compile_with_proxies(&bytes)
        .expect("compile_with_proxies");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let tbl = engine
        .instance_export_table(instance, "t")
        .expect("instance_export_table")
        .expect("externref table export present");

    assert_eq!(engine.table_size(tbl), 1);

    // grow with null externref init — routes through
    // _grow_externref_ proxy.  Pre-grow size = 1 (declared init).
    let prev = engine
        .table_grow(tbl, 2, Value::ExternRef(None))
        .expect("table_grow with null externref init");
    assert_eq!(prev, 1);
    assert_eq!(engine.table_size(tbl), 3);

    // set slot 0 to null externref — routes through
    // _set_externref_ proxy.  Idempotent on a freshly-declared
    // externref table (slot 0 was already null), just proves the
    // wire reaches through.
    engine
        .table_set(tbl, 0, Value::ExternRef(None))
        .expect("table_set with null externref value");
}

/// Full externref round-trip: guest imports a host callback that
/// receives an externref and echoes it back.  Host uses that
/// echoed value to grow / set an externref table.  Later reads
/// via `table_get` return the same host-observable pointer.  End-
/// to-end proof that non-null externref values flow through
/// `HostEngine::call` argv marshaling + the ADR-016 `_val_`
/// proxies + the direct-elems `table_get` workaround.
#[test]
#[cfg(feature = "wamr")]
fn wamr_externref_full_round_trip_via_val_proxies_and_table_get() {
    use std::sync::Arc;
    use wasmcm_host_api::engine::HostFuncCallback;
    use wasmcm_host_api::{ExternBinding, ExternImport, FuncType, ImportKey, ValType, Value};

    let engine = WamrEngine::new();
    // Guest: imports env.stash(externref) which the host echoes
    // back through a shared cell (so we can capture the WAMR
    // ref-mapped externref) and forwards to the driver.  Table
    // starts with one null externref slot and can grow to 4.
    let wat = br#"
        (module
          (import "env" "stash" (func $stash (param externref) (result externref)))
          (table (export "t") 1 4 externref)
          (func (export "seed") (result externref)
            ref.null extern
            call $stash))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();

    // Capture the last externref the host saw for cross-checking.
    let captured = Arc::new(std::sync::Mutex::new(None::<u64>));
    let captured_cb = captured.clone();
    let cb: HostFuncCallback = Arc::new(move |args: &[Value]| -> Result<Vec<Value>, Error> {
        // Whatever the guest handed us, capture + echo.  For the
        // seed call the guest passes ref.null extern, which WAMR
        // ref2obj-converts to a NULL native pointer → we see
        // ExternRef(None) here.  We ignore that.  The purpose of
        // this smoke is proving that a host-side externref value
        // (whatever u64 the host chooses) round-trips through
        // WAMR's externref map.
        if let Value::ExternRef(v) = &args[0] {
            *captured_cb.lock().unwrap() = *v;
        }
        // Return a fabricated non-null externref — the u64 slot id
        // encodes the host's chosen extern-object identity.  Since
        // WAMR is going to store this in its ref map via obj2ref,
        // pick a pointer-shaped value.  When the host later reads
        // it back via table_get, ref2obj should hand back the
        // same u64.
        Ok(vec![Value::ExternRef(Some(0x8badf00d))])
    });
    let cb_handle = engine
        .create_host_func(
            FuncType {
                params: vec![ValType::ExternRef],
                results: vec![ValType::ExternRef],
            },
            cb,
        )
        .expect("create_host_func");

    let module = engine
        .compile_with_proxies(&bytes)
        .expect("compile_with_proxies");
    let instance = engine
        .instantiate(
            module,
            &[ExternImport {
                key: ImportKey {
                    module: "env".to_string(),
                    name: "stash".to_string(),
                },
                binding: ExternBinding::CoreFunc(cb_handle),
            }],
        )
        .expect("instantiate");
    let tbl = engine
        .instance_export_table(instance, "t")
        .expect("instance_export_table")
        .expect("externref table export present");

    // Drive `seed` — the host callback returns
    // `ExternRef(Some(0x8badf00d))` which the guest returns to the
    // host.  We use that value as our test externref.
    let seed_fn = engine
        .instance_export_func(instance, "seed")
        .expect("instance_export_func")
        .expect("seed export present");
    let seed_result = engine.call(seed_fn, &[]).expect("call seed");
    let live_extern = match seed_result.as_slice() {
        [Value::ExternRef(Some(v))] => *v,
        other => panic!("expected non-null ExternRef from seed, got {other:?}"),
    };
    assert_eq!(
        live_extern, 0x8badf00d,
        "WAMR should round-trip host-supplied ExternRef byte-for-byte"
    );

    // Grow the table by 1 with the live externref as init — routes
    // through `_grow_externref_val_` proxy + HostEngine::call's
    // externref argv marshaling.
    let prev = engine
        .table_grow(tbl, 1, Value::ExternRef(Some(live_extern)))
        .expect("table_grow with non-null externref init");
    assert_eq!(prev, 1);
    assert_eq!(engine.table_size(tbl), 2);

    // Read slot 1 back via table_get + direct-elems + ref2obj
    // workaround — verifies the whole externref round-trip.
    match engine.table_get(tbl, 1).expect("table_get slot 1") {
        Value::ExternRef(Some(v)) => assert_eq!(
            v, live_extern,
            "table_get should read back the same externref that table_grow wrote"
        ),
        other => panic!("expected non-null ExternRef at grown slot, got {other:?}"),
    }

    // Slot 0 was the guest's declared init — externref default is
    // null.  table_get should see ExternRef(None).
    match engine.table_get(tbl, 0).expect("table_get slot 0") {
        Value::ExternRef(None) => (),
        other => panic!("expected null ExternRef at declared-init slot 0, got {other:?}"),
    }

    // Also exercise table_set with the externref value — overwrite
    // slot 0 + verify.
    engine
        .table_set(tbl, 0, Value::ExternRef(Some(live_extern)))
        .expect("table_set with non-null externref value");
    match engine
        .table_get(tbl, 0)
        .expect("table_get slot 0 after set")
    {
        Value::ExternRef(Some(v)) => assert_eq!(v, live_extern),
        other => panic!("expected non-null ExternRef after set, got {other:?}"),
    }
}

/// `HostEngine::table_get` on an externref-typed exported table now
/// succeeds via the direct-elems + `wasm_externref_ref2obj`
/// workaround (see `ffi::upstream_status::TABLE_GET`).  A slot in
/// its default null state returns `Value::ExternRef(None)`.  The
/// non-null path is covered end-to-end by
/// `wamr_externref_full_round_trip_via_val_proxies_and_table_get`.
#[test]
#[cfg(feature = "wamr")]
fn wamr_table_get_on_externref_table_returns_null_for_declared_slot() {
    use wasmcm_host_api::Value;

    let engine = WamrEngine::new();
    let wat = br#"
        (module
          (table (export "t") 1 externref))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();
    let module = engine.compile(&bytes).expect("compile");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let tbl = engine
        .instance_export_table(instance, "t")
        .expect("instance_export_table")
        .expect("table export present");

    match engine.table_get(tbl, 0).expect("table_get slot 0") {
        Value::ExternRef(None) => (),
        other => panic!("expected null ExternRef for declared-init externref slot, got {other:?}"),
    }
}

/// ADR-015 D-3: `caller_mediated_call` flipped to `true` on the WAMR
/// backend now that `wamr_dispatch_trampoline` builds a per-call
/// `WamrCallerEngine` view and hands it to Ext / Async callbacks.
/// This smoke drives a guest→host callback whose Ext closure samples
/// `engine.engine_capabilities()` on the view it received and returns
/// `caller_mediated_call as i32`.  Success = the view says `true`
/// (the whole point of the view existing) AND `false` was what the
/// closure would have observed if we'd been handed the outer engine
/// by mistake.  Locks the caller-mediated wire in.
#[test]
#[cfg(feature = "wamr")]
fn wamr_ext_callback_sees_caller_mediated_view() {
    use std::sync::Arc;
    use wasmcm_host_api::engine::HostFuncCallbackExt;
    use wasmcm_host_api::{
        ExternBinding, ExternImport, FuncType, HostEngine, ImportKey, ValType, Value,
    };

    let engine = WamrEngine::new();
    // Guest imports env.probe() -> i32, exports driver() -> i32 that
    // calls probe and returns whatever it hands back.  The Ext
    // closure returns 1 iff the caller-mediated bit is true on the
    // engine handed to it.
    let wat = br#"
        (module
          (import "env" "probe" (func $probe (result i32)))
          (func (export "driver") (result i32)
            call $probe))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();

    let ty = FuncType {
        params: Vec::new(),
        results: vec![ValType::I32],
    };
    let cb: HostFuncCallbackExt = Arc::new(|eng: &dyn HostEngine, _args: &[Value]| {
        let caps = eng.engine_capabilities();
        Ok(vec![Value::I32(i32::from(caps.caller_mediated_call))])
    });
    let cb_handle = engine
        .create_host_func_ext(ty, cb)
        .expect("create_host_func_ext");

    let module = engine.compile(&bytes).expect("compile");
    let imports = [ExternImport {
        key: ImportKey {
            module: "env".to_string(),
            name: "probe".to_string(),
        },
        binding: ExternBinding::CoreFunc(cb_handle),
    }];
    let instance = engine.instantiate(module, &imports).expect("instantiate");
    let driver = engine
        .instance_export_func(instance, "driver")
        .expect("instance_export_func")
        .expect("driver export present");
    let out = engine.call(driver, &[]).expect("call driver");
    match out.as_slice() {
        [Value::I32(1)] => (),
        [Value::I32(0)] => panic!(
            "Ext closure was handed a non-caller-mediated view — the trampoline should \
             be constructing a WamrCallerEngine per ADR-015 D-3"
        ),
        other => panic!("unexpected result: {other:?}"),
    }
}

/// The outer `WamrEngine::engine_capabilities` also advertises
/// `caller_mediated_call: true` now that the trampoline wire is in
/// place.  Locks the flip in — a regression that reverts to `false`
/// would silently make the `wasmcm-runtime` INV-3 async-callback
/// trampoline stop binding against the WAMR backend.
#[test]
fn wamr_outer_engine_caps_advertise_caller_mediated_true() {
    let engine = WamrEngine::new();
    let caps = engine.engine_capabilities();
    assert!(
        caps.caller_mediated_call,
        "WAMR outer engine should advertise caller_mediated_call=true post-ADR-015 D-3 wire"
    );
}

/// SIMD is documented WAMR-limitation for our target: WAMR's own
/// `doc/build_wamr.md` states SIMD is "only supported in AOT mode
/// x86-64 target" — the classic + fast interpreters both reject
/// the SIMD opcode prefix (0xfd) unless `WASM_ENABLE_JIT != 0` at
/// build time, which requires the `llvmjit` cargo feature on
/// wamr-sys (drags LLVM as a compile dep).  Our host runs on aarch64
/// interpreter mode where SIMD is unreachable.  This smoke locks the
/// refusal wording; a future wamr-sys with JIT would flip it and
/// prompt an EngineCapabilities::simd bump.
#[test]
#[cfg(feature = "wamr")]
fn wamr_simd_module_refused_by_interpreter() {
    let engine = WamrEngine::new();
    let wat = br#"
        (module
          (func (export "third_lane") (result i32)
            v128.const i32x4 10 20 30 40
            i32x4.extract_lane 2))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();
    match engine.compile(&bytes) {
        Err(Error::Compile(msg)) => {
            assert!(
                msg.contains("unsupported opcode") || msg.contains("fd"),
                "expected an SIMD-related compile error: {msg}"
            );
        }
        Ok(_) => panic!(
            "SIMD module unexpectedly compiled — wamr-sys may now include \
             JIT support; bump EngineCapabilities::simd to true and rewrite \
             this smoke to assert successful execution"
        ),
        other => panic!("expected Error::Compile for SIMD refusal, got {other:?}"),
    }
}

/// `HostEngine::table_get` on a freshly-grown null slot returns
/// `Value::FuncRef(None)` cleanly, working around the WAMR upstream
/// bug documented in `docs/wamr-table-grow-null-init-bug.md`:
/// `WASM_OP_TABLE_GROW` sign-extends `POP_I32()`'s `int32` return
/// into the `uintptr_t` init slot, so `ref.null func`'s NULL_REF
/// (`0xFFFFFFFF`) becomes `u64::MAX` in the actual table slot instead
/// of `0x00000000_FFFFFFFF`.  Without the client-side pre-check in
/// `HostEngine::table_get`, WAMR's own `wasm_table_get_func_inst`
/// would abort (Debug) or return a garbage pointer (Release).  This
/// smoke locks the shim in place until the upstream fix lands.
#[test]
#[cfg(feature = "wamr")]
fn wamr_table_get_on_freshly_grown_null_slot_short_circuits() {
    use wasmcm_host_api::Value;

    let engine = WamrEngine::new();
    let wat = br#"
        (module
          (func $answer (result i32) i32.const 42)
          (table (export "t") 1 2 funcref)
          (elem (i32.const 0) $answer))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();
    let module = engine
        .compile_with_proxies(&bytes)
        .expect("compile_with_proxies");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let tbl = engine
        .instance_export_table(instance, "t")
        .expect("instance_export_table")
        .expect("table export present");

    // Grow by 1 with null init — proxy pushes ref.null func + delta,
    // WAMR's buggy sign-extension writes u64::MAX into slot 1.
    engine
        .table_grow(tbl, 1, Value::FuncRef(None))
        .expect("grow through ADR-016 proxy");

    // Without the shim in HostEngine::table_get, this would abort with
    // `bh_assert(func_idx < function_count)` at
    // wasm_runtime_common.c:2147.  With the shim it observes the
    // slot's u64::MAX and short-circuits to Value::FuncRef(None).
    match engine.table_get(tbl, 1).expect("table_get slot 1") {
        Value::FuncRef(None) => (),
        other => panic!(
            "expected FuncRef(None) for freshly-grown null slot \
             (WAMR upstream bug workaround should have short-circuited); \
             got {other:?}"
        ),
    }

    // Original slot 0 (initialized via elem section) should still
    // resolve to a valid funcref pointing at $answer.  Confirms the
    // shim doesn't corrupt real values.
    match engine.table_get(tbl, 0).expect("table_get slot 0") {
        Value::FuncRef(Some(fh)) => {
            let out = engine.call(fh, &[]).expect("call slot 0's $answer");
            match out.as_slice() {
                [Value::I32(42)] => (),
                other => panic!("expected 42, got {other:?}"),
            }
        }
        other => panic!("expected non-null FuncRef in slot 0, got {other:?}"),
    }
}

/// `WamrEngine::compile_with_proxies` collapses the two-call
/// `inject_wamr_proxies(bytes)` + `engine.compile(&rewritten)` pattern
/// into one convenience wrapper per ADR-016 §5.  Behavioural parity
/// with the two-call form is what matters — the underlying wire is
/// already exercised by the round-trip smoke below.
#[test]
#[cfg(feature = "wamr")]
fn wamr_compile_with_proxies_matches_two_call_pattern() {
    use wasmcm_host_api::Value;

    let wat = br#"
        (module
          (func $answer (result i32) i32.const 42)
          (table (export "t") 1 2 funcref)
          (elem (i32.const 0) $answer))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();

    let engine = WamrEngine::new();
    // One-call compile — injector runs inline, then compile.
    let module = engine
        .compile_with_proxies(&bytes)
        .expect("compile_with_proxies");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let tbl = engine
        .instance_export_table(instance, "t")
        .expect("instance_export_table")
        .expect("table export present");

    // Proxies are wired; table_grow succeeds.
    let prev = engine
        .table_grow(tbl, 1, Value::FuncRef(None))
        .expect("table_grow through compile_with_proxies-injected proxies");
    assert_eq!(prev, 1);
    assert_eq!(engine.table_size(tbl), 2);
}

/// ADR-016 end-to-end: rewrite a guest via `inject_wamr_proxies` to add
/// the `__wasmcm_proxy__table_grow__t` proxy, then call
/// `HostEngine::table_grow` on the WAMR backend and observe the guest's
/// table growing.  Also confirms `HostEngine::table_set` routes cleanly
/// through the sibling `__wasmcm_proxy__table_set_funcref__t` proxy.
///
/// The pre-proxy state of the guest is minimal: one exported func used
/// as an elem-init reference, one exported table with capacity for two
/// funcref slots (initial 1, max 2 to make the grow visible).  Post-
/// injection the same module + the two proxies is what WamrEngine
/// actually loads and instantiates.
#[test]
#[cfg(feature = "wamr")]
fn wamr_adr_016_table_grow_and_set_round_trip_via_proxies() {
    use wasmcm_cm_host_wamr::inject_wamr_proxies;
    use wasmcm_host_api::Value;

    let wat = br#"
        (module
          (func $answer (result i32) i32.const 42)
          (table (export "t") 1 2 funcref)
          (elem (i32.const 0) $answer))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();

    // ADR-016 injector adds the two proxy exports.
    let rewritten = inject_wamr_proxies(&bytes).expect("inject_wamr_proxies");

    let engine = WamrEngine::new();
    let module = engine.compile(&rewritten).expect("compile");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let tbl = engine
        .instance_export_table(instance, "t")
        .expect("instance_export_table")
        .expect("table export present");

    // Baseline: table is size 1 (declared initial), slot 0 = $answer.
    assert_eq!(engine.table_size(tbl), 1);

    // HostEngine::table_grow via ADR-016 proxy: grow by 1 with null init.
    // Proxy returns the pre-grow size (1) per the WASM table.grow opcode.
    let prev = engine
        .table_grow(tbl, 1, Value::FuncRef(None))
        .expect("table_grow through ADR-016 proxy");
    assert_eq!(prev, 1, "pre-grow size should be 1");

    // Post-grow: size advances to 2.  Locks the end-to-end round trip
    // (host → cached FuncHandle → HostEngine::call → WAMR proxy body →
    // table.grow opcode → returned prev_size → back through the proxy
    // wire).
    assert_eq!(engine.table_size(tbl), 2);

    // HostEngine::table_set via ADR-016 proxy: null-set slot 1
    // (idempotent — the newly-grown slot already contains
    // ref.null func).  Exercises the set proxy end-to-end; a
    // non-null set is deferred per ADR-016 §6.
    engine
        .table_set(tbl, 1, Value::FuncRef(None))
        .expect("table_set through ADR-016 proxy");

    // Post-set: table_get returns None thanks to the
    // freshly-grown-slot workaround (see
    // `docs/wamr-table-grow-null-init-bug.md`).  Also verifies the
    // ADR-016 set proxy didn't corrupt any adjacent state.
    match engine.table_get(tbl, 1).expect("table_get after set") {
        Value::FuncRef(None) => (),
        other => panic!("expected null after null-set, got {other:?}"),
    }
}

/// Without the ADR-016 proxies, `HostEngine::table_grow` /
/// `table_set` refuse cleanly with a diagnostic naming the missing
/// convention symbol.  Locks the WAMR-DESIGN classification in and
/// keeps the failure actionable for consumers who forgot to run
/// `inject_wamr_proxies`.
#[test]
#[cfg(feature = "wamr")]
fn wamr_table_grow_without_proxies_reports_missing_symbol() {
    use wasmcm_host_api::Value;

    let engine = WamrEngine::new();
    // No proxies injected — plain guest.
    let wat = br#"
        (module
          (func $noop)
          (table (export "t") 1 funcref)
          (elem (i32.const 0) $noop))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();
    let module = engine.compile(&bytes).expect("compile");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let tbl = engine
        .instance_export_table(instance, "t")
        .expect("instance_export_table")
        .expect("table export present");

    match engine.table_grow(tbl, 1, Value::FuncRef(None)) {
        Err(Error::UnsupportedFeature(msg)) => {
            assert!(
                msg.contains("__wasmcm_proxy__table_grow__t"),
                "diagnostic should name the missing proxy symbol: {msg}"
            );
            assert!(
                msg.contains("ADR-016") || msg.contains("wamr-table-mutation"),
                "diagnostic should point at ADR-016 / gap doc: {msg}"
            );
        }
        other => panic!("expected UnsupportedFeature naming missing proxy, got {other:?}"),
    }
    match engine.table_set(tbl, 0, Value::FuncRef(None)) {
        Err(Error::UnsupportedFeature(msg)) => {
            assert!(
                msg.contains("__wasmcm_proxy__table_set_funcref__t"),
                "diagnostic should name the missing proxy symbol: {msg}"
            );
        }
        other => panic!("expected UnsupportedFeature naming missing proxy, got {other:?}"),
    }
}

/// Post-a974887 + this-iteration unlock: `table_get` on a non-null
/// funcref materialises a `WamrFunctionRef::Sdk` row that
/// `HostEngine::call` can invoke.  Round-trips `table[0]` through
/// the ADR-014 HostEngine surface.
#[test]
#[cfg(feature = "wamr")]
fn wamr_table_get_non_null_funcref_round_trips() {
    let engine = WamrEngine::new();
    // Table with a single funcref pointing at `answer() -> i32 = 42`.
    let wat = br#"
        (module
          (func $answer (result i32) i32.const 42)
          (table (export "t") 1 funcref)
          (elem (i32.const 0) $answer))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();
    let module = engine.compile(&bytes).expect("compile");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let tbl = engine
        .instance_export_table(instance, "t")
        .expect("instance_export_table")
        .expect("table export present");
    let v = engine.table_get(tbl, 0).expect("table_get slot 0");
    match v {
        wasmcm_host_api::Value::FuncRef(Some(fh)) => {
            let results = engine.call(fh, &[]).expect("call table[0]");
            assert_eq!(results.len(), 1);
            match results[0] {
                wasmcm_host_api::Value::I32(x) => assert_eq!(x, 42),
                other => panic!("unexpected return: {other:?}"),
            }
        }
        other => panic!("expected non-null FuncRef, got {other:?}"),
    }
}
