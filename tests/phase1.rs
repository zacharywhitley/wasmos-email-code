//! Phase-1 integration tests.
//!
//! Level 1: `add_to_linker` must run cleanly against a real `Linker<HostState>`
//! — this verifies the generated `Host*` trait signatures match every impl.
//! Level 2: exercise the impls directly in Rust to prove the semantic layer.
//! An end-to-end test with a real guest component is deferred until we have a
//! guest crate that imports `host:wasmtime`.

use wasmos_runtime::internal::{add_all_to_linker, add_to_linker, caps, HostState};
use wasmtime::component::{Linker, Resource};
use wasmtime::{Engine, Store};

use w::cache::{Host as CacheHost, HostCache};
use w::compiler::{Host as CompilerHost, RegallocAlgorithm};
use w::component::{
    ComponentVal, HostComponent, HostComponentFunc, HostComponentInstance, HostComponentLinker,
};
use w::config::HostEngineConfig;
use w::debug::{BacktraceDetails, Host as DebugHost};
use w::engine::HostEngine;
use w::gc::{Collector, Host as GcHost};
use w::gc_heap::{
    FieldStorage, FieldTypeDescriptor, HostArrayRef, HostArrayRefPre, HostArrayType, HostStructRef,
    HostStructRefPre, HostStructType,
};
use w::instance::{HostInstance, HostWasmGlobal, HostWasmMemory};
use w::interrupt::Host as InterruptHost;
use w::linker::HostLinker;
use w::logging::{Host as LoggingHost, LogLevel};
use w::module::HostModule;
use w::module_compile::Host as ModuleCompileHost;
use w::module_wat::Host as ModuleWatHost;
use w::profiling::{Host as ProfilingHost, ProfilingStrategy};
use w::refs::HostWasmFunc;
use w::refs::Val;
use w::runtime_info::Host as RuntimeInfoHost;
use w::store::{HostStore, StoreLimits};
use w::threads::HostSharedMemory;
use w::trap::TrapCode;
use w::types::{Mutability, ValType};
use w::wasi::HostWasiCtxBuilder;
use wasmos_runtime::host::bootstrap::bootstrap::Host as BootstrapHost;
use wasmos_runtime::host::caps::caps::Host as CapsQueryHost;
use wasmos_runtime::host::wasmtime as w;
use wasmos_runtime::{BootstrapArtifact, BootstrapCtx, CapsCtx};

/// Borrow-copy of an owned `Resource<T>`. Safe because we drive impls
/// directly from Rust; the resource-table only frees on explicit `drop`.
fn b<T: 'static>(r: &Resource<T>) -> Resource<T> {
    Resource::new_borrow(r.rep())
}

/// Sanity-check that `add_to_linker` wires every generated `Host*` trait onto
/// a real component `Linker<HostState>`. If any impl is missing this fails
/// to compile or panics at runtime.
#[tokio::test]
async fn phase1_add_to_linker_wires_up_every_interface() {
    let engine = Engine::default();
    // `add_all_to_linker` grants every interface — sanity check that every
    // generated Host* trait we implement matches the bindgen signatures.
    let mut linker: Linker<HostState> = Linker::new(&engine);
    add_all_to_linker(&mut linker, |s| s).expect("add_all_to_linker");
}

#[tokio::test]
async fn phase1_end_to_end_add_and_memory() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let cfg = <HostState as HostEngineConfig>::new(s);
    <HostState as HostEngineConfig>::set_debug_info(s, b(&cfg), true);
    let engine = <HostState as HostEngine>::from_config(s, cfg).expect("from_config");

    let wat = r#"
        (module
            (memory (export "mem") 1)
            (func (export "add") (param i32 i32) (result i32)
                local.get 0
                local.get 1
                i32.add)
            (data (i32.const 0) "hello"))
    "#;
    let module =
        <HostState as ModuleWatHost>::from_wat(s, b(&engine), wat.to_string()).expect("from_wat");

    let store = <HostState as HostStore>::new(s, engine);
    let instance = <HostState as HostInstance>::instantiate(s, b(&store), module)
        .await
        .expect("instantiate");

    let names = <HostState as HostInstance>::export_names(s, b(&instance), b(&store)).await;
    assert!(names.contains(&"add".to_string()), "no add: {names:?}");
    assert!(names.contains(&"mem".to_string()), "no mem: {names:?}");

    let f = <HostState as HostInstance>::get_func(s, b(&instance), b(&store), "add".to_string())
        .await
        .expect("no `add` export");
    let results =
        <HostState as HostWasmFunc>::call(s, f, b(&store), vec![Val::VI32(21), Val::VI32(21)])
            .await
            .expect("call");
    assert_eq!(results.len(), 1);
    match &results[0] {
        Val::VI32(x) => assert_eq!(*x, 42),
        other => panic!("expected i32(42), got {other:?}"),
    }

    let mem =
        <HostState as HostInstance>::get_memory(s, b(&instance), b(&store), "mem".to_string())
            .await
            .expect("no `mem` export");

    let bytes = <HostState as HostWasmMemory>::read(s, b(&mem), b(&store), 0, 5)
        .await
        .expect("read");
    assert_eq!(&bytes, b"hello");

    <HostState as HostWasmMemory>::write(s, b(&mem), b(&store), 6, b"WORLD".to_vec())
        .await
        .expect("write");
    let back = <HostState as HostWasmMemory>::read(s, mem, store, 6, 5)
        .await
        .expect("read back");
    assert_eq!(&back, b"WORLD");
}

#[tokio::test]
async fn phase1_linker_registers_and_resolves() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let engine = <HostState as HostEngine>::new(s);
    let store = <HostState as HostStore>::new(s, b(&engine));

    let a_wat = r#"(module (func (export "f") (result i32) i32.const 7))"#;
    let a_mod = <HostState as ModuleWatHost>::from_wat(s, b(&engine), a_wat.to_string())
        .expect("A compile");
    let a_inst = <HostState as HostInstance>::instantiate(s, b(&store), a_mod)
        .await
        .expect("A instantiate");

    let b_wat = r#"
        (module
            (import "a" "f" (func $af (result i32)))
            (func (export "g") (result i32) call $af))
    "#;
    let b_mod = <HostState as ModuleWatHost>::from_wat(s, b(&engine), b_wat.to_string())
        .expect("B compile");

    let linker = <HostState as HostLinker>::new(s, engine).await;
    <HostState as HostLinker>::define_instance(s, b(&linker), b(&store), "a".to_string(), a_inst)
        .await
        .expect("define_instance");
    let b_inst = <HostState as HostLinker>::instantiate(s, linker, b(&store), b_mod)
        .await
        .expect("B instantiate");

    let g = <HostState as HostInstance>::get_func(s, b_inst, b(&store), "g".to_string())
        .await
        .expect("no g");
    let out = <HostState as HostWasmFunc>::call(s, g, store, vec![])
        .await
        .expect("call g");
    match &out[..] {
        [Val::VI32(x)] => assert_eq!(*x, 7),
        other => panic!("expected [i32(7)], got {other:?}"),
    }
}

/// Phase 2.1: type introspection on wasm-func/table/global returns real
/// values once we thread a store through the calls.
#[tokio::test]
async fn phase2_1_introspection_reports_real_types() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let engine = <HostState as HostEngine>::new(s);
    let store = <HostState as HostStore>::new(s, b(&engine));

    let wat = r#"
        (module
            (global (export "g") (mut i64) (i64.const 42))
            (func (export "f") (param i32 f32) (result i64)
                i64.const 0))
    "#;
    let m =
        <HostState as ModuleWatHost>::from_wat(s, b(&engine), wat.to_string()).expect("compile");
    let inst = <HostState as HostInstance>::instantiate(s, b(&store), m)
        .await
        .expect("instantiate");

    let f = <HostState as HostInstance>::get_func(s, b(&inst), b(&store), "f".to_string())
        .await
        .expect("no f");
    let params = <HostState as HostWasmFunc>::param_types(s, b(&f), b(&store)).await;
    let results = <HostState as HostWasmFunc>::result_types(s, f, b(&store)).await;
    assert_eq!(params, vec![ValType::I32, ValType::F32]);
    assert_eq!(results, vec![ValType::I64]);

    let g = <HostState as HostInstance>::get_global(s, inst, b(&store), "g".to_string())
        .await
        .expect("no g");
    assert_eq!(
        <HostState as HostWasmGlobal>::content_type(s, b(&g), b(&store)).await,
        ValType::I64,
    );
    assert_eq!(
        <HostState as HostWasmGlobal>::mutability(s, g, store).await,
        Mutability::Mutable,
    );
}

/// Phase 2.1: guest wires a single exported function as a named import into
/// another module via `linker.define-func`.
#[tokio::test]
async fn phase2_1_linker_define_func_composes_across_modules() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let engine = <HostState as HostEngine>::new(s);
    let store = <HostState as HostStore>::new(s, b(&engine));

    // Module A: exports a function returning 100.
    let a_wat = r#"(module (func (export "hundred") (result i32) i32.const 100))"#;
    let a_mod =
        <HostState as ModuleWatHost>::from_wat(s, b(&engine), a_wat.to_string()).expect("A");
    let a_inst = <HostState as HostInstance>::instantiate(s, b(&store), a_mod)
        .await
        .expect("A i");
    let hundred =
        <HostState as HostInstance>::get_func(s, a_inst, b(&store), "hundred".to_string())
            .await
            .expect("no hundred");

    // Module B imports "env.callback" and adds 1.
    let b_wat = r#"
        (module
            (import "env" "callback" (func $cb (result i32)))
            (func (export "run") (result i32)
                call $cb
                i32.const 1
                i32.add))
    "#;
    let b_mod =
        <HostState as ModuleWatHost>::from_wat(s, b(&engine), b_wat.to_string()).expect("B");

    let linker = <HostState as HostLinker>::new(s, engine).await;
    <HostState as HostLinker>::define_func(
        s,
        b(&linker),
        b(&store),
        "env".to_string(),
        "callback".to_string(),
        hundred,
    )
    .await
    .expect("define_func");
    let b_inst = <HostState as HostLinker>::instantiate(s, linker, b(&store), b_mod)
        .await
        .expect("B i");
    let run = <HostState as HostInstance>::get_func(s, b_inst, b(&store), "run".to_string())
        .await
        .expect("no run");
    let out = <HostState as HostWasmFunc>::call(s, run, store, vec![])
        .await
        .expect("run");
    match &out[..] {
        [Val::VI32(x)] => assert_eq!(*x, 101),
        other => panic!("expected [i32(101)], got {other:?}"),
    }
}

/// Phase 2.2: a wasm trap surfaces as a WIT `error` with the trap classified
/// and a non-empty wasm backtrace.
#[tokio::test]
async fn phase2_2_trap_surfaces_code_and_backtrace() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let engine = <HostState as HostEngine>::new(s);
    let store = <HostState as HostStore>::new(s, b(&engine));

    // integer-divide-by-zero, wrapped in a named function for the backtrace.
    let wat = r#"
        (module
            (func $bomb (export "bomb") (result i32)
                i32.const 1
                i32.const 0
                i32.div_s))
    "#;
    let m =
        <HostState as ModuleWatHost>::from_wat(s, b(&engine), wat.to_string()).expect("compile");
    let inst = <HostState as HostInstance>::instantiate(s, b(&store), m)
        .await
        .expect("i");
    let bomb = <HostState as HostInstance>::get_func(s, inst, b(&store), "bomb".to_string())
        .await
        .expect("no bomb");

    let err = <HostState as HostWasmFunc>::call(s, bomb, store, vec![])
        .await
        .expect_err("bomb didn't trap");
    assert_eq!(
        err.trap_code,
        Some(TrapCode::IntegerDivideByZero),
        "expected divide-by-zero, got {:?} — message={:?}",
        err.trap_code,
        err.message
    );
    let bt = err.wasm_backtrace.as_ref().expect("no backtrace");
    assert!(!bt.is_empty(), "empty backtrace");
    // Innermost frame should be `bomb`.
    assert_eq!(
        bt[0].func_name.as_deref(),
        Some("bomb"),
        "frame 0 = {:?}, full bt = {:?}",
        bt[0].func_name,
        bt
    );
}

/// Phase 2.3: any core module instantiated through a `linker` can import
/// `wasi_snapshot_preview1.*`. After attaching a builder with two argv entries
/// the module observes `argc == 2`.
#[tokio::test]
async fn phase2_3_wasi_args_reflected_after_attach() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let engine = <HostState as HostEngine>::new(s);
    let store = <HostState as HostStore>::new(s, b(&engine));

    // Configure two argv entries via the WIT builder and swap the ctx in.
    let builder = <HostState as HostWasiCtxBuilder>::new(s);
    <HostState as HostWasiCtxBuilder>::arg(s, b(&builder), "prog".to_string());
    <HostState as HostWasiCtxBuilder>::arg(s, b(&builder), "arg1".to_string());
    <HostState as HostWasiCtxBuilder>::attach_to(s, builder, b(&store)).expect("attach_to");

    // Module reads argc via wasi_snapshot_preview1.args_sizes_get.
    // WASI preview1 expects the module's memory to be named exactly `memory`.
    let wat = r#"
        (module
            (import "wasi_snapshot_preview1" "args_sizes_get"
                (func $args_sizes_get (param i32 i32) (result i32)))
            (memory (export "memory") 1)
            (func (export "argc") (result i32)
                i32.const 0
                i32.const 4
                call $args_sizes_get
                drop
                i32.const 0
                i32.load))
    "#;
    let m =
        <HostState as ModuleWatHost>::from_wat(s, b(&engine), wat.to_string()).expect("compile");
    let linker = <HostState as HostLinker>::new(s, engine).await;
    let inst = <HostState as HostLinker>::instantiate(s, linker, b(&store), m)
        .await
        .expect("instantiate");
    let argc = <HostState as HostInstance>::get_func(s, inst, b(&store), "argc".to_string())
        .await
        .expect("no argc");
    let out = <HostState as HostWasmFunc>::call(s, argc, store, vec![])
        .await
        .expect("call argc");
    match &out[..] {
        [Val::VI32(x)] => assert_eq!(*x, 2, "argc should be 2 after two `arg` calls"),
        other => panic!("expected [i32(2)], got {other:?}"),
    }
}

/// Phase 2.4: guest compiles a real WASM component from WAT, instantiates it
/// through the component linker, and calls a typed component export.
#[tokio::test]
async fn phase2_4_component_compile_instantiate_call() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let engine = <HostState as HostEngine>::new(s);
    let store = <HostState as HostStore>::new(s, b(&engine));

    // A tiny component that lifts a core wasm add function into a typed
    // component-model export.
    let wat = r#"
        (component
            (core module $m
                (func (export "add") (param i32 i32) (result i32)
                    local.get 0
                    local.get 1
                    i32.add))
            (core instance $mi (instantiate $m))
            (func (export "add") (param "a" u32) (param "b" u32) (result u32)
                (canon lift (core func $mi "add")))
        )
    "#;
    let c = <HostState as HostComponent>::from_wat(s, b(&engine), wat.to_string())
        .await
        .expect("compile");

    let linker = <HostState as HostComponentLinker>::new(s, engine).await;
    let inst = <HostState as HostComponentLinker>::instantiate(s, linker, b(&store), c)
        .await
        .expect("i");

    let add = <HostState as HostComponentInstance>::get_func(s, inst, b(&store), "add".to_string())
        .await
        .expect("no add");

    let out = <HostState as HostComponentFunc>::call(
        s,
        add,
        store,
        vec![ComponentVal::CvU32(19), ComponentVal::CvU32(23)],
    )
    .await
    .expect("call add");
    match &out[..] {
        [ComponentVal::CvU32(x)] => assert_eq!(*x, 42),
        other => panic!("expected [u32(42)], got {other:?}"),
    }
}

/// Phase 3.1: after `store.set-limits` caps memory growth, an attempt to
/// grow past the cap fails via `wasm-memory.grow`.
#[tokio::test]
async fn phase3_1_store_limits_reject_memory_growth() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let engine = <HostState as HostEngine>::new(s);
    let store = <HostState as HostStore>::new(s, b(&engine));

    // Cap total memory at 64 KiB — one wasm page.
    <HostState as HostStore>::set_limits(
        s,
        b(&store),
        StoreLimits {
            max_memory_size: Some(65536),
            max_table_elements: None,
            max_instances: None,
            max_tables: None,
            max_memories: None,
        },
    );

    let wat = r#"(module (memory (export "mem") 1))"#;
    let m =
        <HostState as ModuleWatHost>::from_wat(s, b(&engine), wat.to_string()).expect("compile");
    let inst = <HostState as HostInstance>::instantiate(s, b(&store), m)
        .await
        .expect("instantiate");
    let mem = <HostState as HostInstance>::get_memory(s, inst, b(&store), "mem".to_string())
        .await
        .expect("no mem");

    // Growing by 1 page (would put us at 128 KiB, past the 64 KiB cap) fails.
    let res = <HostState as HostWasmMemory>::grow(s, mem, store, 1).await;
    assert!(
        res.is_err(),
        "grow past limit should have failed, got {res:?}"
    );
}

/// Phase 3.2: attach a compilation cache to a config; a second engine built
/// from the same cache should observe at least one hit after compiling the
/// same module bytes.
#[tokio::test]
async fn phase3_2_cache_records_hits_across_engines() {
    // Unique cache dir per test process to avoid cross-test contamination.
    let cache_dir = std::env::temp_dir().join(format!(
        "wasmos-runtime-cache-{}-{:?}",
        std::process::id(),
        std::thread::current().id(),
    ));
    let _ = std::fs::remove_dir_all(&cache_dir);
    std::fs::create_dir_all(&cache_dir).expect("mkdir cache");

    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let cache =
        <HostState as HostCache>::open(s, cache_dir.to_string_lossy().into()).expect("open cache");

    let wat = r#"(module (func (export "f") (result i32) i32.const 1))"#;

    // First engine: install the cache, build engine, compile module.
    let cfg1 = <HostState as HostEngineConfig>::new(s);
    <HostState as CacheHost>::install_on_config(s, b(&cache), b(&cfg1)).expect("install 1");
    let e1 = <HostState as HostEngine>::from_config(s, cfg1).expect("engine 1");
    let _m1 = <HostState as ModuleWatHost>::from_wat(s, e1, wat.to_string()).expect("compile 1");

    let hits_before = <HostState as HostCache>::hits(s, b(&cache));
    let misses_before = <HostState as HostCache>::misses(s, b(&cache));

    // Second engine: same cache, same module bytes.
    let cfg2 = <HostState as HostEngineConfig>::new(s);
    <HostState as CacheHost>::install_on_config(s, b(&cache), b(&cfg2)).expect("install 2");
    let e2 = <HostState as HostEngine>::from_config(s, cfg2).expect("engine 2");
    let _m2 = <HostState as ModuleWatHost>::from_wat(s, e2, wat.to_string()).expect("compile 2");

    let hits_after = <HostState as HostCache>::hits(s, b(&cache));
    let misses_after = <HostState as HostCache>::misses(s, cache);

    // We expect at least one additional hit from the second compile.
    assert!(
        hits_after > hits_before,
        "expected cache hit on second compile — before hits={hits_before} misses={misses_before}, after hits={hits_after} misses={misses_after}",
    );

    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// Phase 3.3: `logging.log` calls end up in the process's global `log`
/// pipeline at the level and target the guest specified.
#[tokio::test]
async fn phase3_3_log_messages_flow_through_the_log_crate() {
    use std::sync::{Mutex, OnceLock};

    static CAPTURED: OnceLock<Mutex<Vec<(log::Level, String, String)>>> = OnceLock::new();

    struct CapturingLogger;
    impl log::Log for CapturingLogger {
        fn enabled(&self, _m: &log::Metadata) -> bool {
            true
        }
        fn log(&self, record: &log::Record) {
            CAPTURED
                .get()
                .expect("captured init")
                .lock()
                .unwrap()
                .push((
                    record.level(),
                    record.target().into(),
                    record.args().to_string(),
                ));
        }
        fn flush(&self) {}
    }

    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| {
        CAPTURED
            .set(Mutex::new(Vec::new()))
            .expect("captured only set once");
        log::set_boxed_logger(Box::new(CapturingLogger)).expect("set logger");
        log::set_max_level(log::LevelFilter::Trace);
    });

    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    <HostState as LoggingHost>::log(s, LogLevel::Info, "guest.demo".into(), "started".into());
    <HostState as LoggingHost>::log(s, LogLevel::Warn, "guest.demo".into(), "careful".into());
    <HostState as LoggingHost>::log(s, LogLevel::Error, "guest.demo".into(), "bad".into());

    let captured = CAPTURED.get().unwrap().lock().unwrap();
    let mine: Vec<_> = captured
        .iter()
        .filter(|(_, t, _)| t == "guest.demo")
        .cloned()
        .collect();
    assert_eq!(mine.len(), 3, "expected 3 records, got {mine:?}");
    assert_eq!(
        mine[0],
        (log::Level::Info, "guest.demo".into(), "started".into())
    );
    assert_eq!(
        mine[1],
        (log::Level::Warn, "guest.demo".into(), "careful".into())
    );
    assert_eq!(
        mine[2],
        (log::Level::Error, "guest.demo".into(), "bad".into())
    );

    // Bring the level back down so other tests don't drown in wasmtime's own
    // internal debug/trace records flowing through the capturing logger.
    log::set_max_level(log::LevelFilter::Off);
}

/// Phase 3.4: exercise every compiler-config setter, then build an engine
/// and compile a module against it — proves each setter was accepted by the
/// underlying wasmtime::Config.
#[tokio::test]
async fn phase3_4_compiler_setters_produce_a_working_engine() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let cfg = <HostState as HostEngineConfig>::new(s);

    <HostState as CompilerHost>::set_max_wasm_stack(s, b(&cfg), 512 * 1024);
    <HostState as CompilerHost>::set_native_unwind_info(s, b(&cfg), true);
    <HostState as CompilerHost>::set_parallel_compilation(s, b(&cfg), false);
    <HostState as CompilerHost>::set_cranelift_debug_verifier(s, b(&cfg), false);
    <HostState as CompilerHost>::set_cranelift_nan_canonicalization(s, b(&cfg), true);
    <HostState as CompilerHost>::set_cranelift_regalloc_algorithm(
        s,
        b(&cfg),
        RegallocAlgorithm::Backtracking,
    );

    let engine = <HostState as HostEngine>::from_config(s, cfg).expect("from_config");

    let m = <HostState as ModuleWatHost>::from_wat(
        s,
        engine,
        r#"(module (func (export "z") (result i32) i32.const 0))"#.to_string(),
    )
    .expect("compile");
    let exports = <HostState as HostModule>::exports(s, m);
    assert!(exports.iter().any(|e| e.name == "z"));
}

/// Phase 3.5: the profiler-strategy setter is accepted and the config still
/// builds an engine and compiles a module.
#[tokio::test]
async fn phase3_5_profiling_setter_accepts_all_strategies() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    // Exercise every enum value; only `None` is guaranteed to build cleanly
    // on every host (perf-map/VTune/JitDump depend on OS + features), so we
    // only round-trip through Engine::new with None.
    let cfg = <HostState as HostEngineConfig>::new(s);
    for strat in [
        ProfilingStrategy::None,
        ProfilingStrategy::PerfMap,
        ProfilingStrategy::JitDump,
        ProfilingStrategy::VTune,
        ProfilingStrategy::Pulley,
        ProfilingStrategy::None,
    ] {
        <HostState as ProfilingHost>::set_strategy(s, b(&cfg), strat);
    }
    let engine = <HostState as HostEngine>::from_config(s, cfg).expect("from_config");
    let _m = <HostState as ModuleWatHost>::from_wat(
        s,
        engine,
        r#"(module (func (export "z")))"#.to_string(),
    )
    .expect("compile");
}

/// Phase 3.6: the debug-info config setters all take effect and the engine
/// still builds. A round-trip through the divide-by-zero trap surface should
/// still produce a backtrace with a nonzero frame count (proving
/// wasm-backtrace stayed enabled).
#[tokio::test]
async fn phase3_6_debug_setters_dont_break_the_backtrace() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let cfg = <HostState as HostEngineConfig>::new(s);
    <HostState as DebugHost>::set_generate_address_map(s, b(&cfg), true);
    <HostState as DebugHost>::set_wasm_backtrace(s, b(&cfg), true);
    <HostState as DebugHost>::set_wasm_backtrace_details(s, b(&cfg), BacktraceDetails::Enable);
    <HostState as DebugHost>::set_wasm_backtrace_max_frames(s, b(&cfg), 32);

    let engine = <HostState as HostEngine>::from_config(s, cfg).expect("from_config");
    let store = <HostState as HostStore>::new(s, b(&engine));
    let m = <HostState as ModuleWatHost>::from_wat(
        s,
        engine,
        r#"(module (func $bomb (export "bomb") (result i32) i32.const 1 i32.const 0 i32.div_s))"#
            .into(),
    )
    .expect("compile");
    let inst = <HostState as HostInstance>::instantiate(s, b(&store), m)
        .await
        .expect("i");
    let f = <HostState as HostInstance>::get_func(s, inst, b(&store), "bomb".into())
        .await
        .expect("no bomb");
    let err = <HostState as HostWasmFunc>::call(s, f, store, vec![])
        .await
        .expect_err("bomb didn't trap");
    let bt = err.wasm_backtrace.as_ref().expect("backtrace missing");
    assert!(
        !bt.is_empty(),
        "no frames captured despite wasm-backtrace enabled"
    );
}

/// Phase 3.7: gc / threads stubs.
///
/// GC config setters are real and must not break engine construction with
/// GC + function-references + copying collector all on. Shared-memory.open
/// returns an error.
#[tokio::test]
async fn phase3_7_stubs_behave_as_advertised() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    // gc — real setters.
    let cfg = <HostState as HostEngineConfig>::new(s);
    <HostState as HostEngineConfig>::set_wasm_reference_types(s, b(&cfg), true);
    <HostState as GcHost>::set_wasm_function_references(s, b(&cfg), true);
    <HostState as GcHost>::set_wasm_gc(s, b(&cfg), true);
    <HostState as GcHost>::set_collector(s, b(&cfg), Collector::Copying);

    let engine =
        <HostState as HostEngine>::from_config(s, cfg).expect("engine builds with gc+funcrefs on");

    // threads — shared-memory.open requires `max`; None is rejected up front.
    let res = <HostState as HostSharedMemory>::open(s, b(&engine), 1, None);
    let e = res.expect_err("shared-memory.open should require `max`");
    assert!(
        e.message.contains("`max` is required"),
        "unexpected error message: {}",
        e.message,
    );
}

/// Phase 3.8: a component whose `run` function calls
/// `wasi:random/random.get-random-u64` links and executes — proves the p2
/// WASI ctx is wired into the component linker.
#[tokio::test]
async fn phase3_8_component_can_import_wasi_p2_random() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let engine = <HostState as HostEngine>::new(s);
    let store = <HostState as HostStore>::new(s, b(&engine));

    // Component: import wasi:random/random.get-random-u64, lower it through
    // a core module, and export the result as `run: func() -> u64`.
    let wat = r#"
        (component
            (import "wasi:random/random@0.2.12" (instance $r
                (export "get-random-u64" (func (result u64)))
            ))
            (core func $get_lower (canon lower (func $r "get-random-u64")))
            (core module $m
                (import "wasi" "get-random-u64" (func $get (result i64)))
                (func (export "run") (result i64) call $get))
            (core instance $mi (instantiate $m
                (with "wasi" (instance (export "get-random-u64" (func $get_lower))))
            ))
            (func (export "run") (result u64)
                (canon lift (core func $mi "run")))
        )
    "#;
    let c = <HostState as HostComponent>::from_wat(s, b(&engine), wat.to_string())
        .await
        .expect("component compile");
    let linker = <HostState as HostComponentLinker>::new(s, engine).await;
    let inst = <HostState as HostComponentLinker>::instantiate(s, linker, b(&store), c)
        .await
        .expect("instantiate — did wasi:random get wired?");
    let run = <HostState as HostComponentInstance>::get_func(s, inst, b(&store), "run".into())
        .await
        .expect("no run");
    let out = <HostState as HostComponentFunc>::call(s, run, store, vec![])
        .await
        .expect("call");
    match &out[..] {
        [ComponentVal::CvU64(_)] => {} // any 64-bit value is valid
        other => panic!("expected [u64], got {other:?}"),
    }
}

/// Phase 3.10: the default `add_to_linker` (minimum bootstrap) does NOT
/// register wasi / cache / logging etc. Composing `caps::*` grants only
/// the interfaces the embedder wants.
#[tokio::test]
async fn phase3_10_minimum_bootstrap_omits_optional_caps() {
    let engine = Engine::default();

    // Minimum bootstrap alone succeeds — the trait-satisfaction check.
    let mut linker: Linker<HostState> = Linker::new(&engine);
    add_to_linker(&mut linker, |s| s).expect("minimum add_to_linker");

    // Adding an opt-in capability afterward also succeeds.
    caps::wasi(&mut linker, |s| s).expect("caps::wasi opt-in");
    caps::cache(&mut linker, |s| s).expect("caps::cache opt-in");

    // Re-adding an already-registered interface must fail — proves each
    // `caps::*` actually registers something with the linker (not a no-op).
    let res = caps::engine(&mut linker, |s| s);
    assert!(
        res.is_err(),
        "expected duplicate registration to error, got Ok"
    );
}

/// Phase 5.3: `attach-to` populates both the preview-1 ctx (used by core
/// modules) and the preview-2 ctx (used by nested components) from the same
/// builder — so a configured guest can drive both nested-runtime shapes
/// without doing the work twice.
#[tokio::test]
async fn phase5_3_attach_to_wires_both_p1_and_p2_wasi() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let engine = <HostState as HostEngine>::new(s);
    let store = <HostState as HostStore>::new(s, b(&engine));

    let builder = <HostState as HostWasiCtxBuilder>::new(s);
    <HostState as HostWasiCtxBuilder>::arg(s, b(&builder), "prog".to_string());
    <HostState as HostWasiCtxBuilder>::arg(s, b(&builder), "arg1".to_string());
    <HostState as HostWasiCtxBuilder>::attach_to(s, builder, b(&store)).expect("attach_to");

    // p1 side: a core module reading argc — same shape as phase 2.3.
    let core_wat = r#"
        (module
            (import "wasi_snapshot_preview1" "args_sizes_get"
                (func $args_sizes_get (param i32 i32) (result i32)))
            (memory (export "memory") 1)
            (func (export "argc") (result i32)
                i32.const 0
                i32.const 4
                call $args_sizes_get
                drop
                i32.const 0
                i32.load))
    "#;
    let m = <HostState as ModuleWatHost>::from_wat(s, b(&engine), core_wat.to_string())
        .expect("core compile");
    let linker = <HostState as HostLinker>::new(s, b(&engine)).await;
    let core_inst = <HostState as HostLinker>::instantiate(s, linker, b(&store), m)
        .await
        .expect("core i");
    let argc = <HostState as HostInstance>::get_func(s, core_inst, b(&store), "argc".into())
        .await
        .expect("no argc");
    let out = <HostState as HostWasmFunc>::call(s, argc, b(&store), vec![])
        .await
        .expect("call argc");
    assert!(
        matches!(out.as_slice(), [Val::VI32(2)]),
        "p1 argc: expected [i32(2)], got {out:?}",
    );

    // p2 side: a component using wasi:random on the same store — proves
    // `wasi_p2` didn't get clobbered / left uninitialized by attach_to.
    let comp_wat = r#"
        (component
            (import "wasi:random/random@0.2.12" (instance $r
                (export "get-random-u64" (func (result u64)))
            ))
            (core func $get_lower (canon lower (func $r "get-random-u64")))
            (core module $m
                (import "wasi" "get-random-u64" (func $get (result i64)))
                (func (export "run") (result i64) call $get))
            (core instance $mi (instantiate $m
                (with "wasi" (instance (export "get-random-u64" (func $get_lower))))))
            (func (export "run") (result u64)
                (canon lift (core func $mi "run")))
        )
    "#;
    let c = <HostState as HostComponent>::from_wat(s, b(&engine), comp_wat.to_string())
        .await
        .expect("comp compile");
    let clinker = <HostState as HostComponentLinker>::new(s, engine).await;
    let cinst = <HostState as HostComponentLinker>::instantiate(s, clinker, b(&store), c)
        .await
        .expect("comp instantiate — did attach_to break p2?");
    let run = <HostState as HostComponentInstance>::get_func(s, cinst, b(&store), "run".into())
        .await
        .expect("no run");
    let out = <HostState as HostComponentFunc>::call(s, run, store, vec![])
        .await
        .expect("call comp run");
    assert!(
        matches!(out.as_slice(), [ComponentVal::CvU64(_)]),
        "expected [u64(*)], got {out:?}",
    );
}

/// Phase 6.2: a shared-memory opened on one engine and linked into two
/// stores lets both stores read what either wrote — writes cross the
/// store boundary via wasmtime::SharedMemory.
#[tokio::test]
async fn phase6_2_shared_memory_crosses_stores() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    // Engine with shared-memory + threads on.
    let cfg = <HostState as HostEngineConfig>::new(s);
    <HostState as HostEngineConfig>::set_wasm_threads(s, b(&cfg), true);
    <HostState as HostEngineConfig>::set_shared_memory(s, b(&cfg), true);
    let engine = <HostState as HostEngine>::from_config(s, cfg).expect("engine w/ shared-memory");

    // Open a shared memory (1 page min, 2 pages max).
    let sm = <HostState as HostSharedMemory>::open(s, b(&engine), 1, Some(2))
        .expect("open shared-memory");
    assert_eq!(<HostState as HostSharedMemory>::size(s, b(&sm)), 1);

    // Two stores under the same engine; both get their own linker with the
    // shared memory registered as `env.shm`.
    let store_a = <HostState as HostStore>::new(s, b(&engine));
    let store_b = <HostState as HostStore>::new(s, b(&engine));

    let linker_a = <HostState as HostLinker>::new(s, b(&engine)).await;
    <HostState as HostLinker>::define_shared_memory(
        s,
        b(&linker_a),
        b(&store_a),
        "env".into(),
        "shm".into(),
        b(&sm),
    )
    .await
    .expect("define shm on linker A");

    let linker_b = <HostState as HostLinker>::new(s, b(&engine)).await;
    <HostState as HostLinker>::define_shared_memory(
        s,
        b(&linker_b),
        b(&store_b),
        "env".into(),
        "shm".into(),
        b(&sm),
    )
    .await
    .expect("define shm on linker B");

    // Writer: instantiate in store A, store 0x1234 at address 0.
    let writer_wat = r#"
        (module
            (import "env" "shm" (memory 1 2 shared))
            (func (export "write") (param i32) (param i32)
                local.get 0
                local.get 1
                i32.store))
    "#;
    let writer_m = <HostState as ModuleWatHost>::from_wat(s, b(&engine), writer_wat.into())
        .expect("compile writer");
    let writer_inst =
        <HostState as HostLinker>::instantiate(s, b(&linker_a), b(&store_a), writer_m)
            .await
            .expect("instantiate writer");
    let write = <HostState as HostInstance>::get_func(s, writer_inst, b(&store_a), "write".into())
        .await
        .expect("no write");
    <HostState as HostWasmFunc>::call(s, write, b(&store_a), vec![Val::VI32(0), Val::VI32(0x1234)])
        .await
        .expect("writer.write");

    // Reader: instantiate in store B, load from address 0.
    let reader_wat = r#"
        (module
            (import "env" "shm" (memory 1 2 shared))
            (func (export "read") (param i32) (result i32)
                local.get 0
                i32.load))
    "#;
    let reader_m = <HostState as ModuleWatHost>::from_wat(s, b(&engine), reader_wat.into())
        .expect("compile reader");
    let reader_inst =
        <HostState as HostLinker>::instantiate(s, b(&linker_b), b(&store_b), reader_m)
            .await
            .expect("instantiate reader");
    let read = <HostState as HostInstance>::get_func(s, reader_inst, b(&store_b), "read".into())
        .await
        .expect("no read");
    let got = <HostState as HostWasmFunc>::call(s, read, store_b, vec![Val::VI32(0)])
        .await
        .expect("reader.read");
    match got.as_slice() {
        [Val::VI32(v)] => assert_eq!(*v, 0x1234, "reader saw {v:#x}, expected 0x1234"),
        other => panic!("expected [i32], got {other:?}"),
    }
}

/// Phase 7.1: module-compile (raw wasm binary + validate) and module-wat
/// (WAT text) are separate WIT interfaces, so an embedder can grant one
/// without the other. Both round-trip a compile through the impl.
#[tokio::test]
async fn phase7_1_module_compile_and_module_wat_work_independently() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let engine = <HostState as HostEngine>::new(s);

    let wat = r#"(module (func (export "f") (result i32) i32.const 3))"#;

    // module-wat compiles from text.
    let via_wat = <HostState as ModuleWatHost>::from_wat(s, b(&engine), wat.to_string())
        .expect("module-wat should compile");
    let _ = via_wat; // just proving the call path works

    // Round-trip the WAT through wat::parse_str so we have raw binary bytes
    // (matching what a real guest would receive from a network / disk).
    let bin = wat::parse_str(wat).expect("wat -> bin");

    // module-compile validates the binary...
    <HostState as ModuleCompileHost>::validate(s, b(&engine), bin.clone())
        .expect("module-compile should validate a well-formed binary");

    // ...and compiles it.
    let via_bin = <HostState as ModuleCompileHost>::from_binary(s, b(&engine), bin)
        .expect("module-compile should compile a well-formed binary");
    let _ = via_bin;
}

/// Phase 5.4: monomorphic list variants exist on ComponentVal and the
/// variant discriminants can be constructed. Semantic verification of the
/// full canonical-ABI round-trip would require constructing a component
/// whose realloc and memory are hand-authored, which is beyond a smoke test.
#[tokio::test]
async fn phase5_4_component_val_covers_the_new_list_variants() {
    use wasmos_runtime::host::wasmtime::component::ComponentVal as CV;

    let samples: Vec<CV> = vec![
        CV::CvListU8(vec![1, 2, 3]),
        CV::CvListS32(vec![-1, 0, 1]),
        CV::CvListU32(vec![10, 20, 30]),
        CV::CvListS64(vec![-42, 42]),
        CV::CvListU64(vec![100, 200]),
        CV::CvListString(vec!["a".into(), "b".into()]),
        CV::CvKvStrings(vec!["k1".into(), "v1".into(), "k2".into(), "v2".into()]),
    ];
    for v in samples {
        assert!(
            matches!(
                v,
                CV::CvListU8(_)
                    | CV::CvListS32(_)
                    | CV::CvListU32(_)
                    | CV::CvListS64(_)
                    | CV::CvListU64(_)
                    | CV::CvListString(_)
                    | CV::CvKvStrings(_)
            ),
            "unexpected variant: {v:?}",
        );
    }
}

/// Phase 7.2: container variants (cv-record, cv-tuple, cv-variant,
/// cv-option, cv-result-*, cv-enum, cv-flags, cv-list) round-trip through
/// a real component function via the flat-arena convention. Uses a
/// component whose sole export is an identity over a tuple<u32, string> —
/// proves both lower (guest -> host) and lift (host -> guest) walk the
/// arena correctly for nested containers.
#[tokio::test]
async fn phase7_2_container_component_val_round_trip() {
    use wasmos_runtime::host::wasmtime::component::{ComponentVal as CV, RecordField, VariantNode};

    // Discriminant coverage of every new container case first — proves the
    // WIT variants materialize on the guest side.
    let samples: Vec<CV> = vec![
        CV::CvList(vec![0, 1, 2]),
        CV::CvTuple(vec![0, 1]),
        CV::CvRecord(vec![RecordField {
            name: "k".into(),
            value: 3,
        }]),
        CV::CvVariant(VariantNode {
            case: "some".into(),
            payload: Some(4),
        }),
        CV::CvOption(Some(5)),
        CV::CvOption(None),
        CV::CvResultOk(Some(6)),
        CV::CvResultOk(None),
        CV::CvResultErr(Some(7)),
        CV::CvResultErr(None),
        CV::CvEnum("green".into()),
        CV::CvFlags(vec!["read".into(), "write".into()]),
    ];
    for v in samples {
        let _ = format!("{v:?}");
    }

    // Real functional round-trip: identity on tuple<u32, string>.
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let engine = <HostState as HostEngine>::new(s);
    let store = <HostState as HostStore>::new(s, b(&engine));

    // A component whose exported `pair` is a canon-lifted identity over
    // the tuple. Uses a naive bump-allocator for cabi_realloc; the guest
    // hands in a tuple, the wasm builds the return tuple in memory.
    let wat = r#"
        (component
            (core module $m
                (memory (export "memory") 1)
                ;; naive bump: return `new_size` bytes at a fixed offset. Only
                ;; correct for a single allocation; enough for the test.
                (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
                    i32.const 100)
                (func (export "id") (param i32 i32 i32) (result i32)
                    ;; result laid out at offset 200: (u32 @200, str_ptr @204, str_len @208)
                    i32.const 200 local.get 0 i32.store
                    i32.const 204 local.get 1 i32.store
                    i32.const 208 local.get 2 i32.store
                    i32.const 200))
            (core instance $mi (instantiate $m))
            (alias core export $mi "memory" (core memory $memory))
            (alias core export $mi "cabi_realloc" (core func $realloc))
            (func (export "pair") (param "x" (tuple u32 string)) (result (tuple u32 string))
                (canon lift (core func $mi "id") (memory $memory) (realloc $realloc) string-encoding=utf8)))
    "#;
    let c = <HostState as HostComponent>::from_wat(s, b(&engine), wat.into())
        .await
        .expect("compile component");
    let linker = <HostState as HostComponentLinker>::new(s, engine).await;
    let inst = <HostState as HostComponentLinker>::instantiate(s, linker, b(&store), c)
        .await
        .expect("instantiate");
    let pair = <HostState as HostComponentInstance>::get_func(s, inst, b(&store), "pair".into())
        .await
        .expect("no pair");

    // Build the arena:
    //   index 0: cv-tuple([1, 2])  — the root argument
    //   index 1: cv-u32(42)        — first tuple element (child)
    //   index 2: cv-string("hi")   — second tuple element (child)
    let args = vec![
        CV::CvTuple(vec![1, 2]),
        CV::CvU32(42),
        CV::CvString("hi".into()),
    ];

    let out = <HostState as HostComponentFunc>::call(s, pair, store, args)
        .await
        .expect("call pair");

    // Expected: cv-tuple at position 0 with 2 children pointing at the
    // scalars that follow it in the arena.
    let (root, rest) = out.split_first().expect("non-empty");
    let CV::CvTuple(children) = root else {
        panic!("expected root cv-tuple, got {root:?} (full: {out:?})");
    };
    assert_eq!(children.len(), 2, "tuple should have 2 children");
    let first = rest
        .get(children[0] as usize - 1)
        .expect("first child in arena");
    let second = rest
        .get(children[1] as usize - 1)
        .expect("second child in arena");
    assert!(matches!(first, CV::CvU32(42)), "first field: {first:?}");
    assert!(
        matches!(second, CV::CvString(s) if s == "hi"),
        "second field: {second:?}"
    );
}

/// Phase 8.1: `interrupt.epoch-deadline-trap` on a store makes a spinning
/// guest module trap on the next epoch check after
/// `engine.increment-epoch`. Real cooperative-interrupt primitive.
#[tokio::test]
async fn phase8_1_epoch_deadline_trap_stops_a_spinning_module() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    // Config with epoch interruption on.
    let cfg = <HostState as HostEngineConfig>::new(s);
    <HostState as HostEngineConfig>::set_epoch_interruption(s, b(&cfg), true);
    let engine = <HostState as HostEngine>::from_config(s, cfg).expect("engine w/ epochs");

    let store = <HostState as HostStore>::new(s, b(&engine));

    // Set deadline = 0 (already elapsed) and configure the trap behavior.
    <HostState as HostStore>::set_epoch_deadline(s, b(&store), 0);
    <HostState as InterruptHost>::epoch_deadline_trap(s, b(&store));

    // A module that would loop forever without an interrupt.
    let wat = r#"
        (module
            (func (export "spin")
                (loop $l (br $l))))
    "#;
    let m = <HostState as ModuleWatHost>::from_wat(s, b(&engine), wat.into()).expect("compile");
    let inst = <HostState as HostInstance>::instantiate(s, b(&store), m)
        .await
        .expect("instantiate");
    let spin = <HostState as HostInstance>::get_func(s, inst, b(&store), "spin".into())
        .await
        .expect("no spin");

    // Bump the epoch once so the store's deadline (0 beyond current) is
    // guaranteed to be past.
    <HostState as HostEngine>::increment_epoch(s, engine);

    // spin() should trap on the first epoch check inside the loop.
    let e = <HostState as HostWasmFunc>::call(s, spin, store, vec![])
        .await
        .expect_err("spin should have trapped");
    assert_eq!(
        e.trap_code,
        Some(TrapCode::Interrupt),
        "expected interrupt trap, got {:?} — message={:?}",
        e.trap_code,
        e.message,
    );
}

/// Phase 8.2: allocate a wasm-gc struct with two i32 fields, set one, read
/// both. Runs entirely through the WIT surface — proves the whole gc-heap
/// impl works end-to-end without needing any wasm module.
#[tokio::test]
async fn phase8_2_struct_ref_alloc_get_and_set_fields() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    // Config: enable function-references + wasm-gc so StructType::new is legal.
    let cfg = <HostState as HostEngineConfig>::new(s);
    <HostState as HostEngineConfig>::set_wasm_reference_types(s, b(&cfg), true);
    <HostState as GcHost>::set_wasm_function_references(s, b(&cfg), true);
    <HostState as GcHost>::set_wasm_gc(s, b(&cfg), true);
    let engine = <HostState as HostEngine>::from_config(s, cfg).expect("engine");
    let store = <HostState as HostStore>::new(s, b(&engine));

    // struct { mut i32, mut i32 }
    let fields = vec![
        FieldTypeDescriptor {
            mutability: Mutability::Mutable,
            storage: FieldStorage::StValType(ValType::I32),
        },
        FieldTypeDescriptor {
            mutability: Mutability::Mutable,
            storage: FieldStorage::StValType(ValType::I32),
        },
    ];
    let ty =
        <HostState as HostStructType>::create(s, b(&engine), fields).expect("create struct-type");
    assert_eq!(<HostState as HostStructType>::field_count(s, b(&ty)), 2);

    let pre = <HostState as HostStructRefPre>::create(s, b(&store), b(&ty))
        .expect("create struct-ref-pre");

    let inst = <HostState as HostStructRef>::alloc(
        s,
        b(&store),
        b(&pre),
        vec![Val::VI32(10), Val::VI32(20)],
    )
    .expect("alloc struct-ref");

    // Read both fields.
    match <HostState as HostStructRef>::get_field(s, b(&inst), b(&store), 0).expect("get f0") {
        Val::VI32(x) => assert_eq!(x, 10),
        other => panic!("field 0: expected i32(10), got {other:?}"),
    }
    match <HostState as HostStructRef>::get_field(s, b(&inst), b(&store), 1).expect("get f1") {
        Val::VI32(x) => assert_eq!(x, 20),
        other => panic!("field 1: expected i32(20), got {other:?}"),
    }

    // Mutate field 1.
    <HostState as HostStructRef>::set_field(s, b(&inst), b(&store), 1, Val::VI32(99))
        .expect("set f1");
    match <HostState as HostStructRef>::get_field(s, inst, store, 1).expect("get f1 after set") {
        Val::VI32(x) => assert_eq!(x, 99),
        other => panic!("field 1 after set: expected i32(99), got {other:?}"),
    }
}

/// Phase 9.1: allocate a wasm-gc array of i32, read length, mutate one
/// element, read back. Same test rig as phase 8.2 but for arrays.
#[tokio::test]
async fn phase9_1_array_ref_alloc_get_set_and_len() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let cfg = <HostState as HostEngineConfig>::new(s);
    <HostState as HostEngineConfig>::set_wasm_reference_types(s, b(&cfg), true);
    <HostState as GcHost>::set_wasm_function_references(s, b(&cfg), true);
    <HostState as GcHost>::set_wasm_gc(s, b(&cfg), true);
    let engine = <HostState as HostEngine>::from_config(s, cfg).expect("engine");
    let store = <HostState as HostStore>::new(s, b(&engine));

    // array<mut i32>
    let elem = FieldTypeDescriptor {
        mutability: Mutability::Mutable,
        storage: FieldStorage::StValType(ValType::I32),
    };
    let ty = <HostState as HostArrayType>::create(s, b(&engine), elem).expect("array-type");
    let pre = <HostState as HostArrayRefPre>::create(s, b(&store), b(&ty)).expect("pre");
    let arr =
        <HostState as HostArrayRef>::alloc(s, b(&store), b(&pre), 4, Val::VI32(7)).expect("alloc");

    // Length is what we asked for.
    let len = <HostState as HostArrayRef>::len(s, b(&arr), b(&store)).expect("len");
    assert_eq!(len, 4);

    // Every element starts as the fill value.
    for i in 0..4 {
        match <HostState as HostArrayRef>::get(s, b(&arr), b(&store), i).expect("get") {
            Val::VI32(x) => assert_eq!(x, 7, "index {i}"),
            other => panic!("index {i}: expected i32(7), got {other:?}"),
        }
    }

    // Set index 2 to 100.
    <HostState as HostArrayRef>::set(s, b(&arr), b(&store), 2, Val::VI32(100)).expect("set");
    match <HostState as HostArrayRef>::get(s, arr, store, 2).expect("get after set") {
        Val::VI32(x) => assert_eq!(x, 100),
        other => panic!("index 2 after set: expected i32(100), got {other:?}"),
    }
}

/// Phase 10.1: struct-ref upcast to any-ref, downcast back, verify round-trip.
/// Proves the typed-refs plumbing works — the anyref carries a real
/// wasmtime handle across the guest-facing boundary.
#[tokio::test]
async fn phase10_1_struct_upcast_to_anyref_and_downcast() {
    use w::gc_heap::{FieldStorage, FieldTypeDescriptor, HostStructRef};

    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let cfg = <HostState as HostEngineConfig>::new(s);
    <HostState as HostEngineConfig>::set_wasm_reference_types(s, b(&cfg), true);
    <HostState as GcHost>::set_wasm_function_references(s, b(&cfg), true);
    <HostState as GcHost>::set_wasm_gc(s, b(&cfg), true);
    let engine = <HostState as HostEngine>::from_config(s, cfg).expect("engine");
    let store = <HostState as HostStore>::new(s, b(&engine));

    let fields = vec![FieldTypeDescriptor {
        mutability: Mutability::Mutable,
        storage: FieldStorage::StValType(ValType::I32),
    }];
    let ty = <HostState as HostStructType>::create(s, b(&engine), fields).expect("struct-type");
    let pre = <HostState as HostStructRefPre>::create(s, b(&store), b(&ty)).expect("pre");
    let sr = <HostState as HostStructRef>::alloc(s, b(&store), b(&pre), vec![Val::VI32(42)])
        .expect("alloc");

    // Upcast to anyref.
    let ar = <HostState as HostStructRef>::to_anyref(s, b(&sr), b(&store)).expect("upcast");

    // Downcast back to struct-ref.
    let sr2 = <HostState as HostStructRef>::try_from_anyref(s, b(&store), b(&ar))
        .expect("downcast")
        .expect("downcast some");

    // The downcast should point at the same underlying struct — verify field 0.
    match <HostState as HostStructRef>::get_field(s, sr2, store, 0).expect("get field") {
        Val::VI32(x) => assert_eq!(x, 42),
        other => panic!("expected i32(42), got {other:?}"),
    }
}

/// Phase 12.3: an `anyref`-typed global reports Anyref, not Externref.
///
/// Before this phase, every non-func ref type collapsed to `Externref`
/// in the WIT surface (wasmtime_val_type_to_wit had a two-branch
/// heap-type check). Now wasm-gc heap types map to specific WIT variants.
#[tokio::test]
async fn phase12_3_valtype_reports_specific_gc_heap_types() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let cfg = <HostState as HostEngineConfig>::new(s);
    <HostState as HostEngineConfig>::set_wasm_reference_types(s, b(&cfg), true);
    <HostState as GcHost>::set_wasm_function_references(s, b(&cfg), true);
    <HostState as GcHost>::set_wasm_gc(s, b(&cfg), true);
    let engine = <HostState as HostEngine>::from_config(s, cfg).expect("engine");
    let store = <HostState as HostStore>::new(s, b(&engine));

    // Module with an `anyref`-typed global. Its content-type should now
    // report ValType::Anyref, not ValType::Externref.
    let wat = r#"
        (module
            (global (export "g") anyref (ref.null any)))
    "#;
    let m =
        <HostState as ModuleWatHost>::from_wat(s, b(&engine), wat.to_string()).expect("compile");
    let inst = <HostState as HostInstance>::instantiate(s, b(&store), m)
        .await
        .expect("instantiate");
    let g = <HostState as HostInstance>::get_global(s, b(&inst), b(&store), "g".to_string())
        .await
        .expect("no g");
    let ty = <HostState as HostWasmGlobal>::content_type(s, g, store).await;
    assert_eq!(
        ty,
        ValType::Anyref,
        "anyref-typed global should map to WIT Anyref (was Externref)"
    );
}

/// Phase 12.2: multi-thread tokio + N stores in parallel.
///
/// Locks in the invariant documented in the `# Concurrency` block on
/// `HostState`: embedders may spawn one worker per guest, share the outer
/// `Engine`, and the workers do not step on each other. If a `!Send` field
/// ever creeps into `HostState` this test fails to compile.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn phase12_2_multi_thread_concurrent_stores() {
    use std::sync::Arc;
    use wasmtime::component::Component;

    // One shared engine + one shared component; four concurrent stores.
    let mut config = wasmtime::Config::new();
    config.wasm_component_model(true);
    config.async_support(true);
    let engine = Arc::new(Engine::new(&config).expect("engine"));

    // Trivial component with a `run` export that just returns u32.
    let wat = r#"
        (component
            (core module $m
                (func (export "answer") (result i32) i32.const 42))
            (core instance $i (instantiate $m))
            (func (export "run") (result u32)
                (canon lift (core func $i "answer"))))
    "#;
    let comp_bytes = wat::parse_str(wat).expect("component WAT");
    let component = Arc::new(Component::from_binary(&engine, &comp_bytes).expect("compile"));

    // Spawn N workers. Each worker builds its own Linker + Store + HostState,
    // instantiates the shared Component into it, and runs `run`. If any two
    // workers share mutable state accidentally the tokio scheduler surfaces
    // the race as a panic or a wrong return value.
    let mut handles = vec![];
    for _ in 0..8 {
        let engine = engine.clone();
        let component = component.clone();
        handles.push(tokio::spawn(async move {
            let mut linker: wasmtime::component::Linker<HostState> =
                wasmtime::component::Linker::new(&engine);
            add_all_to_linker(&mut linker, |s| s).expect("add_all_to_linker");
            let mut store = wasmtime::Store::new(&engine, HostState::new());
            let inst = linker
                .instantiate_async(&mut store, &component)
                .await
                .expect("instantiate");
            let run = inst.get_func(&mut store, "run").expect("run export");
            let mut out = vec![wasmtime::component::Val::U32(0)];
            run.call_async(&mut store, &[], &mut out)
                .await
                .expect("call run");
            match &out[0] {
                wasmtime::component::Val::U32(x) => *x,
                other => panic!("expected u32, got {other:?}"),
            }
        }));
    }
    for h in handles {
        assert_eq!(h.await.expect("worker join"), 42);
    }
}

/// Phase 13.1: runtime-info reports the tracked wasmtime + WIT versions.
///
/// Regression guard on the version strings — bumping either without
/// updating both consts fails this test.
#[tokio::test]
async fn phase13_1_runtime_info_reports_versions() {
    let outer_engine = Engine::default();
    let mut outer_store = Store::new(&outer_engine, HostState::new());
    let s = outer_store.data_mut();

    let wt = <HostState as RuntimeInfoHost>::wasmtime_version(s);
    let wit = <HostState as RuntimeInfoHost>::wit_version(s);
    // wasmtime crate version — bumped in Cargo.toml + lib.rs together.
    assert_eq!(wt, "46.0.1", "wasmtime version out of sync");
    // WIT package version — bumped in wit/*.wit + lib.rs together.
    assert_eq!(wit, "0.10.0", "WIT version out of sync");
}

/// Phase 14.1: host:bootstrap surfaces artifacts + args.
#[tokio::test]
async fn phase14_1_bootstrap_reports_artifacts_and_args() {
    let outer_engine = Engine::default();
    let mut ctx = BootstrapCtx::default();
    ctx.args = vec!["--policy=strict".into(), "--verbose".into()];
    ctx.artifacts.insert(
        "policy".into(),
        BootstrapArtifact {
            role: "policy-doc".into(),
            digest: "blake3:test".into(),
            bytes: b"{\"mode\":\"strict\"}".to_vec(),
        },
    );
    let state = HostState::new().with_bootstrap(ctx);
    let mut outer_store = Store::new(&outer_engine, state);
    let s = outer_store.data_mut();

    let args = <HostState as BootstrapHost>::args(s);
    assert_eq!(
        args,
        vec!["--policy=strict".to_string(), "--verbose".into()]
    );

    let arts = <HostState as BootstrapHost>::list_artifacts(s);
    assert_eq!(arts.len(), 1);
    assert_eq!(arts[0].name, "policy");
    assert_eq!(arts[0].role, "policy-doc");
    assert_eq!(arts[0].size, 17);

    let bytes = <HostState as BootstrapHost>::get_artifact(s, "policy".into()).expect("get");
    assert_eq!(bytes, b"{\"mode\":\"strict\"}");

    let missing = <HostState as BootstrapHost>::get_artifact(s, "nope".into());
    assert!(missing.is_err(), "unknown artifact must error");
}

/// Phase 14.1: host:caps reports granted set + has/require semantics.
#[tokio::test]
async fn phase14_1_caps_report_granted_has_require() {
    let outer_engine = Engine::default();
    let mut caps_ctx = CapsCtx::default();
    caps_ctx.granted.insert("wasi-p2".into());
    caps_ctx.granted.insert("gc".into());
    let state = HostState::new().with_caps(caps_ctx);
    let mut outer_store = Store::new(&outer_engine, state);
    let s = outer_store.data_mut();

    let mut granted = <HostState as CapsQueryHost>::granted(s);
    granted.sort();
    assert_eq!(granted, vec!["gc".to_string(), "wasi-p2".into()]);

    assert!(<HostState as CapsQueryHost>::has(s, "wasi-p2".into()));
    assert!(!<HostState as CapsQueryHost>::has(s, "logging".into()));

    assert!(<HostState as CapsQueryHost>::require(s, "gc".into()).is_ok());
    let err = <HostState as CapsQueryHost>::require(s, "logging".into())
        .expect_err("ungranted require must fail");
    assert!(err.contains("policy requires cap"), "unexpected: {err}");
}
